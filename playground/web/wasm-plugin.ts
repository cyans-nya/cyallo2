// Builds the playground's WebAssembly module (`playground/wasm`) whenever
// Vite starts a build or the dev server, so `vp dev` and `vp build` need no
// separate step. In dev, a change to any Rust source of the compiler crates or
// the playground crate, or to `core`'s or `debug`'s source, rebuilds the module and reloads
// the page. Production builds also run `wasm-opt` when available.

import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import path from "node:path";
import type { Plugin } from "vite-plus";

const WEB = import.meta.dirname;
const CRATE = path.resolve(WEB, "../wasm");
const CRATES = path.resolve(WEB, "../../crates");
const CORE = path.resolve(WEB, "../../core");
const DEBUG = path.resolve(WEB, "../../debug");
const TARGET = "wasm32-unknown-unknown";
const BUILT = path.join(CRATE, "target", TARGET, "release", "cyallo_playground.wasm");
const OUT_DIR = path.join(WEB, "src/lib/wasm");
const OUT_FILE = path.join(OUT_DIR, "cyallo_playground.wasm");

const WASM_OPT_FLAGS = [
  "-O3",
  "--strip-debug",
  "--enable-simd",
  "--enable-tail-call",
  "--enable-bulk-memory",
  "--enable-sign-ext",
  "--enable-nontrapping-float-to-int",
  "--enable-mutable-globals",
  "--enable-multivalue",
];

function isMissingBinary(err: unknown): boolean {
  return typeof err === "object" && err !== null && "code" in err && err.code === "ENOENT";
}

function buildWasm(optimize: boolean) {
  execFileSync(
    "cargo",
    ["build", "--release", "--target", TARGET],
    // Run from the crate: Cargo reads its `.cargo/config.toml` (the stack
    // size, SIMD) from the current directory, not from the manifest's.
    { cwd: CRATE, stdio: "inherit" },
  );
  mkdirSync(OUT_DIR, { recursive: true });
  if (optimize) {
    try {
      execFileSync("wasm-opt", [...WASM_OPT_FLAGS, BUILT, "-o", OUT_FILE], { stdio: "inherit" });
      return;
    } catch (err) {
      if (!isMissingBinary(err)) throw err;
      console.warn("cyallo-wasm: wasm-opt not found in PATH; copying unoptimized .wasm");
    }
  }
  copyFileSync(BUILT, OUT_FILE);
}

export function cyalloWasm(): Plugin {
  let optimize = false;
  return {
    name: "cyallo-wasm",
    configResolved(config) {
      optimize = config.command === "build";
    },
    buildStart() {
      buildWasm(optimize);
    },
    configureServer(server) {
      server.watcher.add([path.join(CRATE, "src"), CRATES, CORE, DEBUG]);
      server.watcher.on("change", (file) => {
        // `core`'s and `debug`'s `.ya` files are compiled into the module too.
        const rust = file.endsWith(".rs") && !file.includes(`${path.sep}target${path.sep}`);
        const builtin =
          [CORE, DEBUG].some((dir) => file.startsWith(dir + path.sep)) && file.endsWith(".ya");
        if (!rust && !builtin) return;
        try {
          buildWasm(false);
          server.ws.send({ type: "full-reload" });
        } catch (e) {
          server.config.logger.error(`cyallo-wasm: build failed: ${String(e)}`);
        }
      });
    },
  };
}
