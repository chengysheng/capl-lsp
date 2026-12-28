#!/usr/bin/env bash
# Copy the generated CAPL parser from ../tree-sitter-capl into grammar/.
set -euo pipefail
cd "$(dirname "$0")/.."
src="../tree-sitter-capl/src"
mkdir -p grammar/tree_sitter
cp "$src/parser.c" grammar/parser.c
cp "$src"/tree_sitter/*.h grammar/tree_sitter/
echo "synced grammar/parser.c and grammar/tree_sitter headers from $src"
