# Dependencies

Tooling libraries of `cyallo-lsp`. They serve the editor protocol only, and are not ingredients of the language itself (see [Ingredients](../../../docs/ingredients.md) for those).

| Role | Choice | Notes |
| --- | --- | --- |
| Protocol transport | [lsp-server](https://crates.io/crates/lsp-server) | Reads and writes LSP messages on stdio and runs the start-up handshake. Used in `src/server.rs` |
| Protocol types | [lsp-types](https://crates.io/crates/lsp-types) | Capabilities, semantic-token types and notification parameters. Used in `src/server.rs` and `src/tokens.rs` |
| JSON values | [serde_json](https://crates.io/crates/serde_json) | `lsp-server` passes parameters and results as JSON values, so the server builds and reads them with it. Used in `src/server.rs` |

Dev-dependencies: `proptest`, see [Ingredients](../../../docs/ingredients.md).
