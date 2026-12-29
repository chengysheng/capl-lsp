# capl-lsp

A small language server for Vector CAPL (`.can` / `.cin`), used by the
[Zed CAPL extension](https://github.com/chengysheng/zed-capl). It currently
implements **go to definition** for CAPL functions, `testcase` / `testfunction`
definitions, variables and enumeration members.

## What it does

- `textDocument/definition` on a function call name jumps to its definition:
  1. definitions in the same file;
  2. definitions in files referenced by `#include "..."` (resolved relative to
     the including file, transitively);
  3. for files that are themselves included by other files (typically `.cin`):
     the include program they belong to — the nearest file that (transitively)
     `#include`s the current file, together with everything that file includes.
     This picks the right definition when several programs in the workspace
     define the same name;
  4. definitions in any other `.can` / `.cin` file of the workspace (or of the
     file's directory when the file is outside the workspace root).
- Variables resolve with CAPL scoping rules: local variables in enclosing
  blocks (including `for (int i = ...)` declarations), function parameters,
  then global variables from `variables { ... }` blocks, then enumeration
  members (`enum`), and finally global variables / enumerators from included
  files, the include program, and the rest of the workspace. Locals and
  parameters shadow globals; declarations must appear before the reference.
- Also works when the cursor is on the name of a function / test case /
  variable / parameter / enumerator definition.
- Not treated as references: struct/message field names (`msg.dlc`), selector
  keywords (`msg.byte(0)`), initializer designators (`{ x = 0.5 }`), `@sysvar`
  / `$signal` paths, event arguments and type names.
- CAPL files saved as GBK (CANoe's `/*@!Encoding:936*/`) are decoded when read
  from disk, so definitions in GBK `.can`/`.cin` files resolve correctly.
- Text sync is full-document; unsaved editor content is always preferred over
  the copy on disk.

It parses CAPL with the [`tree-sitter-capl`](https://github.com/chengysheng/tree-sitter-capl)
grammar. The generated parser (`parser.c` and the `tree_sitter/` headers) is
vendored in `grammar/` and compiled by `build.rs`; after changing the grammar,
refresh it with `scripts/sync-grammar.sh` (or point `CAPL_GRAMMAR_SRC` at
another grammar `src` directory).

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
- Struct fields accessed through a variable (`point.x`) are not resolved to
  their declaration (would need type inference); struct/enum type names and
  message/DBC symbols are not jumping targets either.
- The workspace scan is capped at 400 `.can`/`.cin` files and skips `.git`,
  `node_modules`, `target`, `local-corpus` and `grammars` directories.

## License

MIT
