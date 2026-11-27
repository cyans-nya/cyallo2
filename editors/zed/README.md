# Cyallo for Zed

Syntax highlighting for `.ya` and `.yas` files. The highlighting comes from
the `cyallo lsp` language server, as semantic tokens, so it always matches the
lexer.

## Try it

1. Install the `cyallo` binary so that it is on your `PATH`, from the
   repository root:

   ```bash
   cargo install --path .
   ```

2. In Zed, run **zed: install dev extension** and choose this folder
   (`editors/zed`). Zed builds the extension for WebAssembly itself, which needs
   Rust installed with `rustup`.

3. Turn semantic tokens on for Cyallo in your Zed `settings.json`. They are off
   by default, and this language has no tree-sitter grammar, so `"full"` is
   the mode to use:

   ```json
   {
     "languages": {
       "Cyallo": { "semantic_tokens": "full" }
     }
   }
   ```

4. Open a `.ya` file. Run **editor: restart language server** if the colors do
   not appear. Server problems show in **dev: open language server logs**.

## What is highlighted

`keyword`, `comment`, `string`, `number` and `operator` are standard token
types. `lifetime`, `punctuation` and `error` are custom ones, colored by the
rules in `languages/cyallo/semantic_token_rules.json`. Identifiers get no
token: a lexer cannot tell a function from a variable.
