//! Tree-sitter based parsing helpers for CAPL.

use tree_sitter::{Node, Parser, Tree};
use tree_sitter_language::LanguageFn;

unsafe extern "C" {
    fn tree_sitter_capl() -> *const ();
}

pub fn language() -> tree_sitter::Language {
    tree_sitter::Language::new(unsafe { LanguageFn::from_raw(tree_sitter_capl) })
}

pub fn parse(source: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&language()).ok()?;
    parser.parse(source, None)
}

/// A function-like definition (user function, test case or test function).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Def {
    pub name: String,
    pub start_byte: usize,
    pub end_byte: usize,
}

/// Collects all `function_definition`, `testcase` and `testfunction` names.
pub fn definitions(tree: &Tree, source: &str) -> Vec<Def> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if matches!(node.kind(), "function_definition" | "testcase" | "testfunction") {
            if let Some(name_node) = node.child_by_field_name("name") {
                if let Ok(name) = name_node.utf8_text(bytes) {
                    out.push(Def {
                        name: name.to_string(),
                        start_byte: name_node.start_byte(),
                        end_byte: name_node.end_byte(),
                    });
                }
            }
        }
        for i in (0..node.child_count()).rev() {
            if let Some(child) = node.child(i) {
                stack.push(child);
            }
        }
    }
    out
}

/// Returns the symbol name if `byte_offset` points at (or right after) the name
/// of a function call, or at the name of a function / test case definition.
pub fn symbol_at(tree: &Tree, source: &str, byte_offset: usize) -> Option<String> {
    let node = identifier_at(tree.root_node(), byte_offset)?;
    let parent = node.parent()?;
    let is_name = match parent.kind() {
        "call_expression" => parent.child_by_field_name("function") == Some(node),
        "function_definition" | "testcase" | "testfunction" => {
            parent.child_by_field_name("name") == Some(node)
        }
        _ => false,
    };
    if !is_name {
        return None;
    }
    node.utf8_text(source.as_bytes()).ok().map(str::to_string)
}

fn identifier_at(root: Node<'_>, offset: usize) -> Option<Node<'_>> {
    // Prefer an identifier that strictly contains the cursor; fall back to one
    // that ends at the cursor (the cursor is often placed right after a word).
    find_identifier(root, offset, false).or_else(|| find_identifier(root, offset, true))
}

fn find_identifier(root: Node<'_>, offset: usize, inclusive_end: bool) -> Option<Node<'_>> {
    let mut best: Option<Node<'_>> = None;
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let start = node.start_byte();
        let end = node.end_byte();
        let contains = if inclusive_end {
            start <= offset && offset <= end
        } else {
            start <= offset && offset < end
        };
        if !contains {
            continue;
        }
        if node.kind() == "identifier" {
            let better = match best {
                None => true,
                Some(previous) => (end - start) < (previous.end_byte() - previous.start_byte()),
            };
            if better {
                best = Some(node);
            }
            continue;
        }
        for i in 0..node.child_count() {
            if let Some(child) = node.child(i) {
                stack.push(child);
            }
        }
    }
    best
}

/// Returns the paths of files referenced with `#include "..."` in `tree`.
pub fn included_files(tree: &Tree, source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "preproc_include" => {
                for i in 0..node.child_count() {
                    if let Some(child) = node.child(i) {
                        if child.kind() == "string_literal" {
                            if let Ok(text) = child.utf8_text(bytes) {
                                if let Some(path) = unquote(text) {
                                    out.push(path);
                                }
                            }
                        }
                    }
                }
            }
            "preproc_directive" => {
                if let Ok(text) = node.utf8_text(bytes) {
                    if let Some(path) = include_from_directive(text) {
                        out.push(path);
                    }
                }
            }
            _ => {}
        }
        for i in (0..node.child_count()).rev() {
            if let Some(child) = node.child(i) {
                stack.push(child);
            }
        }
    }
    out
}

fn unquote(text: &str) -> Option<String> {
    let inner = text.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

fn include_from_directive(text: &str) -> Option<String> {
    let rest = text.trim_start().strip_prefix('#')?.trim_start();
    let rest = rest.strip_prefix("include")?;
    let rest = rest.trim_start();
    if rest.starts_with('"') {
        let end = rest[1..].find('"')? + 2;
        unquote(&rest[..end])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
int Add(int a, int b)
{
    return a + b;
}

void MainTest()
{
    int x = Add(1, 2);
    Add(3, 4);
    write("x=%d", x);
}

testcase TC_First()
{
    MainTest();
}
"#;

    #[test]
    fn finds_definitions() {
        let tree = parse(SAMPLE).unwrap();
        let defs = definitions(&tree, SAMPLE);
        let names: Vec<&str> = defs.iter().map(|def| def.name.as_str()).collect();
        assert_eq!(names, vec!["Add", "MainTest", "TC_First"]);
    }

    #[test]
    fn finds_called_function_name() {
        let tree = parse(SAMPLE).unwrap();
        let offset = SAMPLE.find("Add(3, 4)").unwrap() + 1;
        assert_eq!(symbol_at(&tree, SAMPLE, offset).as_deref(), Some("Add"));
        // Cursor right at the end of the name.
        let end = SAMPLE.find("Add(3, 4)").unwrap() + 3;
        assert_eq!(symbol_at(&tree, SAMPLE, end).as_deref(), Some("Add"));
    }

    #[test]
    fn finds_testcase_call_and_definition() {
        let tree = parse(SAMPLE).unwrap();
        let call = SAMPLE.find("MainTest();").unwrap() + 2;
        assert_eq!(symbol_at(&tree, SAMPLE, call).as_deref(), Some("MainTest"));
        let def = SAMPLE.find("testcase TC_First").unwrap() + "testcase ".len() + 1;
        assert_eq!(symbol_at(&tree, SAMPLE, def).as_deref(), Some("TC_First"));
    }

    #[test]
    fn ignores_non_call_identifiers() {
        let tree = parse(SAMPLE).unwrap();
        let variable = SAMPLE.find("int x").unwrap() + 4;
        assert_eq!(symbol_at(&tree, SAMPLE, variable), None);
        let call = SAMPLE.find("write(").unwrap() + 1;
        assert_eq!(symbol_at(&tree, SAMPLE, call).as_deref(), Some("write"));
    }

    #[test]
    fn extracts_includes() {
        let source = "includes\n{\n    #include \"Sub\\\\Helper.cin\"\n    #include \"Other.cin\"\n}\n";
        let tree = parse(source).unwrap();
        assert_eq!(
            included_files(&tree, source),
            vec!["Sub\\Helper.cin", "Other.cin"]
        );
    }
}
