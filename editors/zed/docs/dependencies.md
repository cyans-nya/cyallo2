# Dependencies

Tooling library of the Zed extension. The extension is a separate crate, outside the workspace: Zed builds it to `wasm32-wasip2`, and it needs none of the language's crates.

| Role | Choice | Notes |
| --- | --- | --- |
| Extension API | [zed_extension_api](https://crates.io/crates/zed_extension_api) | The interface Zed gives extensions. The extension uses it only to find the `cyallo` binary and start `cyallo lsp`. Used in `src/lib.rs` |
