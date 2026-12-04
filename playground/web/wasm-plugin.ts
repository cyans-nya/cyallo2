// Builds the playground's WebAssembly module (`playground/wasm`) whenever
// Vite starts a build or the dev server, so `vp dev` and `vp build` need no
// separate step. In dev, a change to any Rust source of the compiler crates or
// the playground crate, or to `core`'s or `debug`'s source, rebuilds the module and reloads
// the page.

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

function buildWasm() {
  execFileSync(
    "cargo",
    ["build", "--release", "--target", TARGET],
    // Run from the crate: Cargo reads its `.cargo/config.toml` (the stack
    // size, SIMD) from the current directory, not from the manifest's.
    { cwd: CRATE, stdio: "inherit" },
  );
  mkdirSync(OUT_DIR, { recursive: true });
  copyFileSync(BUILT, path.join(OUT_DIR, "cyallo_playground.wasm"));
}

export function cyalloWasm(): Plugin {
  return {
    name: "cyallo-wasm",
    buildStart() {
      buildWasm();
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
          buildWasm();
          server.ws.send({ type: "full-reload" });
        } catch (e) {
          server.config.logger.error(`cyallo-wasm: build failed: ${String(e)}`);
        }
      });
    },
  };
}
