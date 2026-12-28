# capl-lsp

A small language server for Vector CAPL (`.can` / `.cin`), used by the
[Zed CAPL extension](../zed-capl). It currently implements **go to definition**
for CAPL functions, `testcase` and `testfunction` definitions.

## What it does

- `textDocument/definition` on a function call name jumps to its definition:
  1. definitions in the same file;
  2. definitions in files referenced by `#include "..."` (resolved relative to
     the including file, transitively);
  3. definitions in any other `.can` / `.cin` file of the workspace (or of the
     file's directory when the file is outside the workspace root).
- Also works when the cursor is on the name of a function / test case definition.
- CAPL files saved as GBK (CANoe's `/*@!Encoding:936*/`) are decoded when read
  from disk, so definitions in GBK `.can`/`.cin` files resolve correctly.
- Text sync is full-document; unsaved editor content is always preferred over
  the copy on disk.

It parses CAPL with the `tree-sitter-capl` grammar in `../tree-sitter-capl`
(`src/parser.c`, compiled by `build.rs`; override the location with the
`CAPL_GRAMMAR_SRC` environment variable).

## Build and test

```sh
cargo test                                  # unit tests (parser helpers, resolution, UTF-16/GBK)
cargo build --release                       # produces target/release/capl-lsp.exe
node scripts/smoke-test.mjs                 # end-to-end LSP stdio test against the release exe
```

Install by copying `target/release/capl-lsp.exe` into a directory on `PATH`
(for example `C:\Users\<user>\.local\bin`). The Zed extension starts it with
`worktree.which("capl-lsp")`.

## Protocol

- Transport: stdio, `Content-Length` framed JSON-RPC 2.0.
- Capabilities: `textDocumentSync: 1` (full), `definitionProvider: true`.
- Requests are answered synchronously; unknown requests get `-32601`.
- Errors/logs go to stderr or JSON-RPC errors only; stdout is reserved for LSP.

## Limitations

- Only `textDocument/definition` is implemented (no hover, completion,
  diagnostics or references yet).
- Overloaded CAPL functions return all matching definitions as a location list.
- Variables, structs, enums and messages are not indexed; only functions, test
  cases and test functions.
- The workspace scan is capped at 400 `.can`/`.cin` files and skips `.git`,
  `node_modules`, `target`, `local-corpus` and `grammars` directories.

## License

MIT
