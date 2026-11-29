// Builds the playground's WebAssembly module (`playground/wasm`) whenever
// Vite starts a build or the dev server, so `vp dev` and `vp build` need no
// separate step. In dev, a change to any Rust source of the lexer, parser or
// playground crate rebuilds the module and reloads the page.

import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import path from "node:path";
import type { Plugin } from "vite-plus";

const WEB = import.meta.dirname;
const CRATE = path.resolve(WEB, "../wasm");
const CRATES = path.resolve(WEB, "../../crates");
const TARGET = "wasm32-unknown-unknown";
const BUILT = path.join(CRATE, "target", TARGET, "release", "cyallo_playground.wasm");
const OUT_DIR = path.join(WEB, "src/lib/wasm");

function buildWasm() {
  execFileSync(
    "cargo",
    ["build", "--release", "--target", TARGET, "--manifest-path", path.join(CRATE, "Cargo.toml")],
    { stdio: "inherit" },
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
      server.watcher.add([path.join(CRATE, "src"), CRATES]);
      server.watcher.on("change", (file) => {
        if (!file.endsWith(".rs") || file.includes(`${path.sep}target${path.sep}`)) return;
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
