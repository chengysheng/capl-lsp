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

/// A named definition (function, test case, global variable, enumerator).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Def {
    pub name: String,
    pub start_byte: usize,
    pub end_byte: usize,
}

fn push_def(node: Node, bytes: &[u8], out: &mut Vec<Def>) {
    if let Ok(name) = node.utf8_text(bytes) {
        out.push(Def {
            name: name.to_string(),
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
        });
    }
}

/// Collects all `function_definition`, `testcase` and `testfunction` names.
pub fn definitions(tree: &Tree, source: &str) -> Vec<Def> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if matches!(node.kind(), "function_definition" | "testcase" | "testfunction") {
            if let Some(name_node) = node.child_by_field_name("name") {
                push_def(name_node, bytes, &mut out);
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

/// Collects global variables declared directly in `variables { ... }` blocks
/// (including variables declared together with a struct/enum definition).
pub fn global_variables(tree: &Tree, source: &str) -> Vec<Def> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if node.kind() == "variables_block" {
            for i in 0..node.child_count() {
                let Some(child) = node.child(i) else { continue };
                match child.kind() {
                    "declaration" => collect_declaration_names(child, bytes, &mut out),
                    "struct_definition" | "enum_definition" => {
                        if let Some(declarators) = child.child_by_field_name("declarators") {
                            collect_declarator_names(declarators, bytes, &mut out);
                        }
                    }
                    _ => {}
                }
            }
            // Do not descend further: local declarations, struct fields and
            // nested definitions are not global variables.
            continue;
        }
        for i in (0..node.child_count()).rev() {
            if let Some(child) = node.child(i) {
                stack.push(child);
            }
        }
    }
    out
}

/// Collects all enumeration members (`enum Foo { A, B }`).
pub fn enumerators(tree: &Tree, source: &str) -> Vec<Def> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if node.kind() == "enumerator" {
            if let Some(name_node) = node.child_by_field_name("name") {
                push_def(name_node, bytes, &mut out);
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

fn collect_declaration_names(declaration: Node, bytes: &[u8], out: &mut Vec<Def>) {
    for i in 0..declaration.child_count() {
        let Some(child) = declaration.child(i) else { continue };
        if child.kind() == "declarator_list" {
            collect_declarator_names(child, bytes, out);
        }
    }
}

fn collect_declarator_names(declarator_list: Node, bytes: &[u8], out: &mut Vec<Def>) {
    for i in 0..declarator_list.child_count() {
        let Some(child) = declarator_list.child(i) else { continue };
        if child.kind() == "declarator" {
            if let Some(name_node) = child.child_by_field_name("name") {
                push_def(name_node, bytes, out);
            }
        }
    }
}

/// Result of resolving the identifier under the cursor within one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// Definition name ranges `(start_byte, end_byte)` in the current file.
    Local(Vec<(usize, usize)>),
    /// A function name without a definition in the current file.
    ExternalFunction(String),
    /// A variable / enumeration member name without a definition in the current file.
    ExternalVariable(String),
}

/// Resolves the identifier at `byte_offset`: function calls and definitions,
/// variable declarations and references (locals, parameters, globals,
/// enumerators), and `testcase` / `testfunction` names.
///
/// Returns `None` when the cursor is not on a navigable symbol (types, field
/// names, `@sysvar` / `$signal` paths, event arguments, ...).
pub fn resolve_at(tree: &Tree, source: &str, byte_offset: usize) -> Option<Resolution> {
    let bytes = source.as_bytes();
    let node = identifier_at(tree.root_node(), byte_offset)?;
    let range = (node.start_byte(), node.end_byte());
    let name = node.utf8_text(bytes).ok()?.to_string();
    let parent = node.parent()?;

    match parent.kind() {
        "call_expression" if parent.child_by_field_name("function") == Some(node) => {
            let ranges: Vec<_> = definitions(tree, source)
                .into_iter()
                .filter(|def| def.name == name)
                .map(|def| (def.start_byte, def.end_byte))
                .collect();
            if ranges.is_empty() {
                Some(Resolution::ExternalFunction(name))
            } else {
                Some(Resolution::Local(ranges))
            }
        }
        "function_definition" | "testcase" | "testfunction" | "parameter" | "declarator"
        | "enumerator"
            if parent.child_by_field_name("name") == Some(node) =>
        {
            Some(Resolution::Local(vec![range]))
        }
        "field_name" | "struct_type" | "enum_type" | "struct_definition" | "enum_definition"
        | "symbol_path" | "scoped_identifier" | "qualified_name" | "event_argument"
        | "message_name" | "diag_message_type" | "message_like_type" | "type_specifier"
        | "associative_key_type" => None,
        _ => resolve_variable_reference(tree, source, node, &name),
    }
}

fn resolve_variable_reference(
    tree: &Tree,
    source: &str,
    node: Node<'_>,
    name: &str,
) -> Option<Resolution> {
    // Struct / message initializer designators like `{ x = 0.5, dlc = 8 }`
    // name fields, not variables.
    if is_initializer_designator(node) {
        return None;
    }

    let bytes = source.as_bytes();

    // 1. Local scopes, innermost block first, then function parameters.
    let mut ancestor = node.parent();
    while let Some(current) = ancestor {
        match current.kind() {
            "compound_statement" => {
                if let Some(range) =
                    find_declaration_in_block(current, node.start_byte(), name, bytes)
                {
                    return Some(Resolution::Local(vec![range]));
                }
            }
            "for_statement" => {
                if let Some(initializer) = current.child_by_field_name("initializer") {
                    if initializer.kind() == "declaration" {
                        if let Some(range) =
                            find_declarator_range(initializer, node.start_byte(), name, bytes)
                        {
                            return Some(Resolution::Local(vec![range]));
                        }
                    }
                }
            }
            "function_definition" | "testcase" | "testfunction" => {
                if let Some(parameters) = current.child_by_field_name("parameters") {
                    if let Some(range) = find_parameter_range(parameters, name, bytes) {
                        return Some(Resolution::Local(vec![range]));
                    }
                }
            }
            _ => {}
        }
        ancestor = current.parent();
    }

    // 2. Global variables declared in `variables { ... }` in this file.
    if let Some(def) = global_variables(tree, source)
        .into_iter()
        .find(|def| def.name == name)
    {
        return Some(Resolution::Local(vec![(def.start_byte, def.end_byte)]));
    }

    // 3. Enumeration members defined in this file.
    if let Some(def) = enumerators(tree, source)
        .into_iter()
        .find(|def| def.name == name)
    {
        return Some(Resolution::Local(vec![(def.start_byte, def.end_byte)]));
    }

    // 4. Search included / workspace files for global variables and enumerators.
    Some(Resolution::ExternalVariable(name.to_string()))
}

fn is_initializer_designator(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    if parent.kind() != "assignment_expression"
        || parent.child_by_field_name("left") != Some(node)
    {
        return false;
    }
    matches!(
        parent.parent().map(|grandparent| grandparent.kind()),
        Some("initializer_list")
    )
}

fn find_declaration_in_block(
    block: Node<'_>,
    before_byte: usize,
    name: &str,
    bytes: &[u8],
) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for i in 0..block.child_count() {
        let Some(child) = block.child(i) else { continue };
        if child.kind() != "declaration" {
            continue;
        }
        if let Some(range) = find_declarator_range(child, before_byte, name, bytes) {
            if best.is_none_or(|(start, _)| range.0 > start) {
                best = Some(range);
            }
        }
    }
    best
}

fn find_declarator_range(
    declaration: Node<'_>,
    before_byte: usize,
    name: &str,
    bytes: &[u8],
) -> Option<(usize, usize)> {
    for i in 0..declaration.child_count() {
        let Some(list) = declaration.child(i) else { continue };
        if list.kind() != "declarator_list" {
            continue;
        }
        for j in 0..list.child_count() {
            let Some(declarator) = list.child(j) else { continue };
            if declarator.kind() != "declarator" {
                continue;
            }
            let Some(name_node) = declarator.child_by_field_name("name") else {
                continue;
            };
            if name_node.start_byte() >= before_byte {
                continue;
            }
            if name_node.utf8_text(bytes).ok() == Some(name) {
                return Some((name_node.start_byte(), name_node.end_byte()));
            }
        }
    }
    None
}

fn find_parameter_range(
    parameter_list: Node<'_>,
    name: &str,
    bytes: &[u8],
) -> Option<(usize, usize)> {
    for i in 0..parameter_list.child_count() {
        let Some(parameter) = parameter_list.child(i) else { continue };
        if parameter.kind() != "parameter" {
            continue;
        }
        let Some(name_node) = parameter.child_by_field_name("name") else {
            continue;
        };
        if name_node.utf8_text(bytes).ok() == Some(name) {
            return Some((name_node.start_byte(), name_node.end_byte()));
        }
    }
    None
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
variables
{
    int gValue = 1;
    message 0x100 gMsg = {dlc = 8};
    enum State
    {
        State_Off = 0,
        State_On = 1
    };
}

int Add(int a, int b)
{
    int local = a + gValue;
    return local + b;
}

void MainTest()
{
    int x = Add(1, 2);
    int gValue = 5;
    gMsg.byte(0) = (byte)gValue;
    gMsg.dlc = 8;
    switch (State_On)
    {
        case State_Off:
            break;
    }
    write("x=%d", x);
}

testcase TC_First()
{
    MainTest();
}
"#;

    fn resolve(source: &str, needle: &str) -> Resolution {
        let tree = parse(source).unwrap();
        let offset = source.find(needle).unwrap();
        resolve_at(&tree, source, offset).unwrap()
    }

    /// Byte range of word inside the first occurrence of anchor.
    fn name_range(source: &str, anchor: &str, word: &str) -> (usize, usize) {
        let base = source.find(anchor).unwrap();
        let start = base + anchor.find(word).unwrap();
        (start, start + word.len())
    }

    #[test]
    fn finds_definitions() {
        let tree = parse(SAMPLE).unwrap();
        let defs = definitions(&tree, SAMPLE);
        let names: Vec<&str> = defs.iter().map(|def| def.name.as_str()).collect();
        assert_eq!(names, vec!["Add", "MainTest", "TC_First"]);
    }

    #[test]
    fn finds_global_variables_and_enumerators() {
        let tree = parse(SAMPLE).unwrap();
        let globals: Vec<String> = global_variables(&tree, SAMPLE)
            .into_iter()
            .map(|def| def.name)
            .collect();
        assert_eq!(globals, vec!["gValue", "gMsg"]);
        let members: Vec<String> = enumerators(&tree, SAMPLE)
            .into_iter()
            .map(|def| def.name)
            .collect();
        assert_eq!(members, vec!["State_Off", "State_On"]);
    }

    #[test]
    fn resolves_function_call_and_definition() {
        // Call `Add(1, 2)` resolves to its definition in the same file.
        let call = resolve(SAMPLE, "Add(1, 2)");
        let def_range = name_range(SAMPLE, "Add(int a", "Add");
        assert_eq!(call, Resolution::Local(vec![def_range]));

        // Cursor right at the end of the call name.
        let tree = parse(SAMPLE).unwrap();
        let end = SAMPLE.find("Add(1, 2)").unwrap() + 3;
        assert_eq!(resolve_at(&tree, SAMPLE, end), Some(call));

        // Definition name resolves to itself; unknown call goes external.
        assert_eq!(
            resolve(SAMPLE, "MainTest()"),
            Resolution::Local(vec![name_range(SAMPLE, "void MainTest", "MainTest")])
        );
        assert_eq!(
            resolve(SAMPLE, "write(\"x=%d\""),
            Resolution::ExternalFunction("write".to_string())
        );
    }

    #[test]
    fn resolves_local_variable_and_parameter() {
        // `local` usage in Add resolves to `int local`.
        let local_ref = SAMPLE.rfind("return local").unwrap() + "return ".len();
        let tree = parse(SAMPLE).unwrap();
        assert_eq!(
            resolve_at(&tree, SAMPLE, local_ref),
            Some(Resolution::Local(vec![name_range(SAMPLE, "local = a", "local")]))
        );

        // Parameter `b` usage resolves to the parameter name.
        let param_ref = SAMPLE.find("+ b;").unwrap() + 2;
        assert_eq!(
            resolve_at(&tree, SAMPLE, param_ref),
            Some(Resolution::Local(vec![name_range(SAMPLE, "int b)", "b")]))
        );

        // Cursor on the declaration name itself resolves to itself.
        assert_eq!(
            resolve(SAMPLE, "local = a"),
            Resolution::Local(vec![name_range(SAMPLE, "local = a", "local")])
        );
    }

    #[test]
    fn resolves_global_variable_and_enum_member() {
        // `gValue` in Add (no local yet) resolves to the global declaration.
        let ref_in_add = SAMPLE.find("a + gValue").unwrap() + 4;
        let tree = parse(SAMPLE).unwrap();
        assert_eq!(
            resolve_at(&tree, SAMPLE, ref_in_add),
            Some(Resolution::Local(vec![name_range(SAMPLE, "gValue = 1", "gValue")]))
        );

        // A local variable declared before the reference shadows the global.
        let use_local = SAMPLE.find("(byte)gValue").unwrap() + "(byte)".len();
        assert_eq!(
            resolve_at(&tree, SAMPLE, use_local),
            Some(Resolution::Local(vec![name_range(SAMPLE, "gValue = 5", "gValue")]))
        );

        // Enumeration member usage resolves to the enumerator definition.
        let state_use = SAMPLE.find("switch (State_On)").unwrap() + "switch (".len();
        assert_eq!(
            resolve_at(&tree, SAMPLE, state_use),
            Some(Resolution::Local(vec![name_range(SAMPLE, "State_On = 1", "State_On")]))
        );
    }

    #[test]
    fn ignores_non_variable_identifiers() {
        let tree = parse(SAMPLE).unwrap();
        // Field names: `gMsg.dlc`, `gMsg.byte`.
        let field = SAMPLE.find("dlc = 8;").unwrap();
        assert_eq!(resolve_at(&tree, SAMPLE, field), None);
        let selector = SAMPLE.find("byte(0) = (byte)").unwrap();
        assert_eq!(resolve_at(&tree, SAMPLE, selector), None);
        // Initializer designators: `{dlc = 8}`.
        let designator = SAMPLE.find("dlc = 8}").unwrap();
        assert_eq!(resolve_at(&tree, SAMPLE, designator), None);
        // The variable before a field access still resolves.
        let var = SAMPLE.find("gMsg.dlc").unwrap();
        assert_eq!(
            resolve_at(&tree, SAMPLE, var),
            Some(Resolution::Local(vec![name_range(SAMPLE, "gMsg = {dlc", "gMsg")]))
        );
    }

    #[test]
    fn ignores_sysvar_signal_and_event_arguments() {
        let source = r#"
on message EngineData
{
    @sysvar::Demo::Counter = @this;
    $LightState = $LightSwitch::OnOff;
    write("%d", @Namespace::Param);
}
"#;
        let tree = parse(source).unwrap();
        for needle in ["Demo::Counter", "this;", "LightState =", "LightSwitch::OnOff", "Namespace::Param"] {
            let offset = source.find(needle).unwrap() + 1;
            assert_eq!(resolve_at(&tree, source, offset), None, "needle: {needle}");
        }
        let event_arg = source.find("EngineData").unwrap();
        assert_eq!(resolve_at(&tree, source, event_arg), None);
    }

    #[test]
    fn resolves_for_loop_declaration() {
        let source = "void f()\n{\n    for (int i = 0; i < 3; i++)\n    {\n        write(\"%d\", i);\n    }\n}\n";
        let tree = parse(source).unwrap();
        let offset = source.rfind("i)").unwrap();
        assert_eq!(
            resolve_at(&tree, source, offset),
            Some(Resolution::Local(vec![name_range(source, "i = 0", "i")]))
        );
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
