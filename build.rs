use std::path::PathBuf;

fn main() {
    // The CAPL parser is vendored in `grammar/` (synced from the
    // tree-sitter-capl repository with scripts/sync-grammar.sh).
    // Set CAPL_GRAMMAR_SRC to compile against another grammar `src` directory.
    let grammar_src = std::env::var("CAPL_GRAMMAR_SRC")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("grammar"));
    let grammar_src = grammar_src.canonicalize().unwrap_or_else(|error| {
        panic!(
            "CAPL grammar sources not found at {:?}: {error}. \
             Run scripts/sync-grammar.sh or set CAPL_GRAMMAR_SRC to the src directory of tree-sitter-capl.",
            grammar_src
        )
    });
    // cl.exe cannot open sources below a `\\?\` verbatim path.
    let grammar_src = match grammar_src.to_string_lossy().strip_prefix(r"\\?\") {
        Some(stripped) => PathBuf::from(stripped),
        None => grammar_src,
    };
    let parser = grammar_src.join("parser.c");
    println!("cargo:rerun-if-changed={}", parser.display());
    println!("cargo:rerun-if-env-changed=CAPL_GRAMMAR_SRC");

    cc::Build::new()
        .include(&grammar_src)
        .file(&parser)
        .warnings(false)
        .compile("tree_sitter_capl");
}
