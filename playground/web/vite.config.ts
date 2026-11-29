import path from "node:path";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import tailwindcss from "@tailwindcss/vite";
import { defineConfig, lazyPlugins } from "vite-plus";
import { cyalloWasm } from "./wasm-plugin.ts";

export default defineConfig({
  fmt: {},
  lint: {
    jsPlugins: [{ name: "vite-plus", specifier: "vite-plus/oxlint-plugin" }],
    rules: { "vite-plus/prefer-vite-plus-imports": "error" },
    // Vite+'s type checker can't see what a `.svelte` file exports from its
    // `<script module>` (shadcn-svelte's variants and prop types), so types
    // are checked by `svelte-check` instead (the `check` script runs both).
    options: { typeAware: true, typeCheck: false },
  },
  plugins: lazyPlugins(() => [cyalloWasm(), tailwindcss(), svelte()]),
  resolve: {
    alias: {
      $lib: path.resolve("./src/lib"),
    },
  },
  // Relative asset paths, so the built site works from any directory.
  base: "./",
  // CodeMirror is most of the bundle, and the page loads it up front anyway.
  build: { chunkSizeWarningLimit: 1024 },
});
