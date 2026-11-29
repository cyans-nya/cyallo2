# Cyallo docs

| Document | What it covers |
| --- | --- |
| [Design note](./design_note.md) | The language and its implementation: pipeline, IRs, desugarings, backend rules |
| [Syntax](./syntax.md) | The surface syntax the parser follows (settled questions S1–S27), and the few points still open |
| [Open questions](./open_questions.md) | Design decisions not made yet, and the list of settled ones |
| [Lexer reference](./lexer_reference.md) | Research notes: SIMD scanning and keyword lookup in pierre's highlighter, and what carries over to Cyallo's lexer |
| [Collector comparison](./gc_comparison.md) | Research notes: how Go, V8 and the JVM collect garbage, and what Cyallo takes from each |
| [Code quality enforcements](./code_quality_enforcements.md) | Rules for writing code in this project |
| [Playground](../playground/README.md) | The web page that shows the lexer's tokens and the parser's AST, and how it is built |
| [Ingredients](./ingredients.md) | Third-party libraries and what each is for |
