//! Resolution of "go to definition" requests.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use lsp_types::{GotoDefinitionParams, GotoDefinitionResponse, Location, Range};

use crate::capl::{self, Resolution};
use crate::text::{
    byte_to_position, decode, normalize_key, path_to_uri, position_to_byte, uri_to_path,
};

const MAX_WORKSPACE_FILES: usize = 400;
const SKIPPED_DIRS: &[&str] = &[".git", "node_modules", "target", "local-corpus", "grammars"];

pub struct ServerState {
    workspace_root: Option<PathBuf>,
    documents: HashMap<PathBuf, String>,
}

impl ServerState {
    pub fn new(workspace_root: Option<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.map(|root| normalize_key(&root)),
            documents: HashMap::new(),
        }
    }

    /// Stores the latest text of an open document (called on didOpen / didChange).
    pub fn set_document(&mut self, uri: &lsp_types::Uri, text: String) {
        if let Some(path) = uri_to_path(uri) {
            self.documents.insert(normalize_key(&path), text);
        }
    }

    pub fn close_document(&mut self, uri: &lsp_types::Uri) {
        if let Some(path) = uri_to_path(uri) {
            self.documents.remove(&normalize_key(&path));
        }
    }

    fn text_for(&self, key: &Path) -> Option<String> {
        if let Some(text) = self.documents.get(key) {
            return Some(text.clone());
        }
        std::fs::read(key).ok().map(|bytes| decode(&bytes))
    }

    pub fn goto_definition(&self, params: GotoDefinitionParams) -> Option<GotoDefinitionResponse> {
        let position = params.text_document_position_params.position;
        let uri = &params.text_document_position_params.text_document.uri;
        let path = uri_to_path(uri)?;
        let key = normalize_key(&path);
        let source = self.text_for(&key)?;
        let tree = capl::parse(&source)?;

        let byte_offset = position_to_byte(&source, position);
        let mut locations = Vec::new();
        let mut seen_locations: HashSet<String> = HashSet::new();

        let lookup = match capl::resolve_at(&tree, &source, byte_offset)? {
            Resolution::Local(ranges) => {
                push_ranges(&key, &source, ranges, &mut locations, &mut seen_locations);
                return (!locations.is_empty())
                    .then_some(GotoDefinitionResponse::Array(locations));
            }
            Resolution::ExternalFunction(name) => Lookup::Function(name),
            Resolution::ExternalVariable(name) => Lookup::Variable(name),
        };

        let mut visited_files: HashSet<PathBuf> = HashSet::new();
        visited_files.insert(key.clone());

        // 1. Definitions in files referenced through #include (transitively).
        for (include_key, include_text) in include_closure(self, &key, &source) {
            visited_files.insert(include_key.clone());
            collect_matches(
                &include_key,
                &include_text,
                &lookup,
                &mut locations,
                &mut seen_locations,
            );
        }

        // 2. Definitions in the CAPL program the file belongs to: every
        // workspace file that (transitively) includes the current file is
        // searched together with its own #include closure. This picks the
        // right definition when several programs in the workspace define the
        // same name (for example when editing a shared `.cin` file).
        if locations.is_empty() {
            if let Some(root) = self.scan_root(&key) {
                let (forward, reverse) = self.build_include_graph(&root);
                for includer in includers_of(&reverse, &key) {
                    self.collect_from_file(
                        &includer,
                        &lookup,
                        &mut visited_files,
                        &mut locations,
                        &mut seen_locations,
                    );
                    for sibling in forward_closure(&forward, &includer) {
                        self.collect_from_file(
                            &sibling,
                            &lookup,
                            &mut visited_files,
                            &mut locations,
                            &mut seen_locations,
                        );
                    }
                    if !locations.is_empty() {
                        break;
                    }
                }
            }
        }

        // 3. Fallback: any other .can/.cin file under the scan root.
        if locations.is_empty() {
            if let Some(root) = self.scan_root(&key) {
                for file in capl_files_under(&root) {
                    let file_key = normalize_key(&file);
                    self.collect_from_file(
                        &file_key,
                        &lookup,
                        &mut visited_files,
                        &mut locations,
                        &mut seen_locations,
                    );
                }
            }
        }

        if locations.is_empty() {
            None
        } else {
            Some(GotoDefinitionResponse::Array(locations))
        }
    }

    fn collect_from_file(
        &self,
        file_key: &Path,
        lookup: &Lookup,
        visited: &mut HashSet<PathBuf>,
        locations: &mut Vec<Location>,
        seen: &mut HashSet<String>,
    ) {
        if !visited.insert(file_key.to_path_buf()) {
            return;
        }
        let Some(text) = self.text_for(file_key) else {
            return;
        };
        collect_matches(file_key, &text, lookup, locations, seen);
    }

    /// Direct `#include` edges between the CAPL files under `root`:
    /// `(forward, reverse)` adjacency maps.
    fn build_include_graph(
        &self,
        root: &Path,
    ) -> (HashMap<PathBuf, Vec<PathBuf>>, HashMap<PathBuf, Vec<PathBuf>>) {
        let mut forward: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
        let mut reverse: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
        for file in capl_files_under(root) {
            let key = normalize_key(&file);
            forward.entry(key.clone()).or_default();
            let Some(text) = self.text_for(&key) else {
                continue;
            };
            let Some(tree) = capl::parse(&text) else {
                continue;
            };
            let Some(dir) = key.parent() else {
                continue;
            };
            for include in capl::included_files(&tree, &text) {
                let candidate = dir.join(&include);
                if !candidate.is_file() {
                    continue;
                }
                let include_key = normalize_key(&candidate);
                forward.entry(key.clone()).or_default().push(include_key.clone());
                reverse.entry(include_key).or_default().push(key.clone());
            }
        }
        (forward, reverse)
    }

    /// Directory to scan for sibling CAPL files: the workspace root when the
    /// current file lives inside it, otherwise the directory of the file.
    fn scan_root(&self, current: &Path) -> Option<PathBuf> {
        match &self.workspace_root {
            Some(root) if current.starts_with(root) => Some(root.clone()),
            _ => current.parent().map(Path::to_path_buf),
        }
    }
}

/// What to look for when searching included / workspace files.
enum Lookup {
    Function(String),
    Variable(String),
}

/// Collects `#include` targets starting from `current_key`, recursively.
fn include_closure(
    state: &ServerState,
    current_key: &Path,
    current_source: &str,
) -> Vec<(PathBuf, String)> {
    let mut visited: HashSet<PathBuf> = HashSet::new();
    visited.insert(current_key.to_path_buf());
    let mut queue: VecDeque<(PathBuf, String)> = VecDeque::new();
    queue.push_back((current_key.to_path_buf(), current_source.to_string()));
    let mut out = Vec::new();

    while let Some((key, source)) = queue.pop_front() {
        let Some(tree) = capl::parse(&source) else {
            continue;
        };
        let Some(dir) = key.parent() else {
            continue;
        };
        for include in capl::included_files(&tree, &source) {
            let candidate = dir.join(&include);
            if !candidate.is_file() {
                continue;
            }
            let file_key = normalize_key(&candidate);
            if !visited.insert(file_key.clone()) {
                continue;
            }
            let Some(text) = state.text_for(&file_key) else {
                continue;
            };
            out.push((file_key.clone(), text.clone()));
            queue.push_back((file_key, text));
        }
    }
    out
}

/// Files reachable from `start` through `#include` edges (excluding `start`).
fn forward_closure(forward: &HashMap<PathBuf, Vec<PathBuf>>, start: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::from([start.to_path_buf()]);
    let mut queue: VecDeque<PathBuf> = VecDeque::from([start.to_path_buf()]);
    while let Some(file) = queue.pop_front() {
        for next in forward.get(&file).into_iter().flatten() {
            if seen.insert(next.clone()) {
                out.push(next.clone());
                queue.push_back(next.clone());
            }
        }
    }
    out
}

/// Files that (transitively) include `current`, nearest first.
fn includers_of(reverse: &HashMap<PathBuf, Vec<PathBuf>>, current: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::from([current.to_path_buf()]);
    let mut queue: VecDeque<PathBuf> = VecDeque::from([current.to_path_buf()]);
    while let Some(file) = queue.pop_front() {
        for includer in reverse.get(&file).into_iter().flatten() {
            if seen.insert(includer.clone()) {
                out.push(includer.clone());
                queue.push_back(includer.clone());
            }
        }
    }
    out
}

fn collect_matches(
    path_key: &Path,
    source: &str,
    lookup: &Lookup,
    locations: &mut Vec<Location>,
    seen: &mut HashSet<String>,
) {
    let Some(tree) = capl::parse(source) else {
        return;
    };
    let Some(uri) = path_to_uri(path_key) else {
        return;
    };
    let (name, defs) = match lookup {
        Lookup::Function(name) => (name, capl::definitions(&tree, source)),
        Lookup::Variable(name) => {
            let mut defs = capl::global_variables(&tree, source);
            defs.extend(capl::enumerators(&tree, source));
            (name, defs)
        }
    };
    for def in defs {
        if &def.name != name {
            continue;
        }
        push_location(&uri, source, (def.start_byte, def.end_byte), locations, seen);
    }
}

fn push_ranges(
    path_key: &Path,
    source: &str,
    ranges: Vec<(usize, usize)>,
    locations: &mut Vec<Location>,
    seen: &mut HashSet<String>,
) {
    let Some(uri) = path_to_uri(path_key) else {
        return;
    };
    for range in ranges {
        push_location(&uri, source, range, locations, seen);
    }
}

fn push_location(
    uri: &lsp_types::Uri,
    source: &str,
    (start, end): (usize, usize),
    locations: &mut Vec<Location>,
    seen: &mut HashSet<String>,
) {
    let range = Range::new(
        byte_to_position(source, start),
        byte_to_position(source, end),
    );
    let dedup_key = format!("{}:{:?}", uri.as_str(), range);
    if seen.insert(dedup_key) {
        locations.push(Location {
            uri: uri.clone(),
            range,
        });
    }
}

fn capl_files_under(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
            if is_dir {
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                if name.starts_with('.') || SKIPPED_DIRS.iter().any(|skip| skip.eq_ignore_ascii_case(name)) {
                    continue;
                }
                stack.push(path);
            } else if let Some(ext) = path.extension().and_then(|ext| ext.to_str()) {
                if ext.eq_ignore_ascii_case("can") || ext.eq_ignore_ascii_case("cin") {
                    out.push(path);
                    if out.len() >= MAX_WORKSPACE_FILES {
                        return out;
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::GotoDefinitionParams;

    fn definition_params(uri: &lsp_types::Uri, line: u32, character: u32) -> GotoDefinitionParams {
        serde_json::from_value(serde_json::json!({
            "textDocument": { "uri": uri.as_str() },
            "position": { "line": line, "character": character }
        }))
        .unwrap()
    }

    fn location_paths(response: Option<GotoDefinitionResponse>) -> Vec<String> {
        match response {
            Some(GotoDefinitionResponse::Array(locations)) => locations
                .into_iter()
                .map(|location| {
                    uri_to_path(&location.uri)
                        .unwrap()
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect(),
            Some(GotoDefinitionResponse::Scalar(location)) => vec![uri_to_path(&location.uri)
                .unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()],
            _ => Vec::new(),
        }
    }

    fn pos_of(source: &str, line_needle: &str, word: &str) -> (u32, u32) {
        let lines: Vec<&str> = source.split('\n').collect();
        let line = lines
            .iter()
            .position(|line| line.contains(line_needle))
            .unwrap();
        let character = lines[line].find(word).unwrap();
        (line as u32, character as u32)
    }

    #[test]
    fn resolves_definition_across_includes_and_workspace() {
        let dir = std::env::temp_dir().join(format!("capl-lsp-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let main_source = "includes\n{\n    #include \"lib.cin\"\n}\n\nvoid MainTest()\n{\n    helper_from_lib();\n    helper_from_other();\n    missing_function();\n}\n";
        let lib_source = "void helper_from_lib()\n{\n}\n";
        let other_source = "void helper_from_other()\n{\n}\n";
        std::fs::write(dir.join("main.can"), main_source).unwrap();
        std::fs::write(dir.join("lib.cin"), lib_source).unwrap();
        std::fs::write(dir.join("other.cin"), other_source).unwrap();

        let main_uri = path_to_uri(&dir.join("main.can")).unwrap();
        let mut state = ServerState::new(Some(dir.clone()));
        state.set_document(&main_uri, main_source.to_string());

        // helper_from_lib() on line 7 (0-based), inside the name.
        let from_lib = state.goto_definition(definition_params(&main_uri, 7, 8));
        assert_eq!(location_paths(from_lib), vec!["lib.cin"]);

        // helper_from_other() on line 8 -> not included, found by workspace scan.
        let from_other = state.goto_definition(definition_params(&main_uri, 8, 8));
        assert_eq!(location_paths(from_other), vec!["other.cin"]);

        // missing_function() on line 9 -> nothing.
        let missing = state.goto_definition(definition_params(&main_uri, 9, 8));
        assert!(missing.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_definition_on_disk_gbk_file() {
        let dir = std::env::temp_dir().join(format!("capl-lsp-gbk-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // "void helper()" preceded by a GBK-encoded comment line ("// 你好").
        let mut gbk_bytes = vec![b'/', b'/', b' ', 0xC4, 0xE3, 0xBA, 0xC3, b'\n'];
        gbk_bytes.extend_from_slice(b"void gbk_helper()\n{\n}\n");
        std::fs::write(dir.join("gbk.cin"), &gbk_bytes).unwrap();
        let main_source = "void MainTest()\n{\n    gbk_helper();\n}\n";
        std::fs::write(dir.join("main.can"), main_source).unwrap();

        let main_uri = path_to_uri(&dir.join("main.can")).unwrap();
        let mut state = ServerState::new(Some(dir.clone()));
        state.set_document(&main_uri, main_source.to_string());

        let response = state.goto_definition(definition_params(&main_uri, 2, 8));
        assert_eq!(location_paths(response), vec!["gbk.cin"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prefers_definitions_from_the_same_include_program() {
        let dir = std::env::temp_dir().join(format!("capl-lsp-program-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Program A: a.can includes a_part.cin and a_helper.cin.
        let a_can = "includes\n{\n    #include \"a_part.cin\"\n    #include \"a_helper.cin\"\n}\n";
        let a_part = "void part_user()\n{\n    helper();\n    g_shared_var = 1;\n}\n";
        let a_helper = "variables\n{\n    int g_shared_var;\n}\n\nvoid helper()\n{\n}\n";
        // Program B: b.can includes b_helper.cin, which defines the same names.
        let b_can = "includes\n{\n    #include \"b_helper.cin\"\n}\n";
        let b_helper = "variables\n{\n    int g_shared_var;\n}\n\nvoid helper()\n{\n}\n";
        std::fs::write(dir.join("a.can"), a_can).unwrap();
        std::fs::write(dir.join("a_part.cin"), a_part).unwrap();
        std::fs::write(dir.join("a_helper.cin"), a_helper).unwrap();
        std::fs::write(dir.join("b.can"), b_can).unwrap();
        std::fs::write(dir.join("b_helper.cin"), b_helper).unwrap();

        let a_part_uri = path_to_uri(&dir.join("a_part.cin")).unwrap();
        let mut state = ServerState::new(Some(dir.clone()));
        state.set_document(&a_part_uri, a_part.to_string());

        // helper() and g_shared_var exist in both a_helper.cin and
        // b_helper.cin; only a_helper.cin is part of a_part.cin's include
        // program, so the jump must resolve to it uniquely.
        let (line, character) = pos_of(a_part, "helper();", "helper");
        let response = state.goto_definition(definition_params(&a_part_uri, line, character));
        assert_eq!(location_paths(response), vec!["a_helper.cin"]);

        let (line, character) = pos_of(a_part, "g_shared_var = 1;", "g_shared_var");
        let response = state.goto_definition(definition_params(&a_part_uri, line, character));
        assert_eq!(location_paths(response), vec!["a_helper.cin"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_local_and_cross_file_variables() {
        let dir = std::env::temp_dir().join(format!("capl-lsp-var-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let main_source = "includes\n{\n    #include \"lib.cin\"\n}\n\nvoid MainTest()\n{\n    int local_value = g_shared + g_other;\n    write(\"%d\", local_value);\n}\n";
        let lib_source = "variables\n{\n    int g_shared;\n}\n\nvoid lib_helper()\n{\n    g_shared = 1;\n}\n";
        let other_source = "variables\n{\n    int g_other;\n}\n";
        std::fs::write(dir.join("main.can"), main_source).unwrap();
        std::fs::write(dir.join("lib.cin"), lib_source).unwrap();
        std::fs::write(dir.join("other.cin"), other_source).unwrap();

        let main_uri = path_to_uri(&dir.join("main.can")).unwrap();
        let mut state = ServerState::new(Some(dir.clone()));
        state.set_document(&main_uri, main_source.to_string());

        // Global variable from the included file.
        let (line, character) = pos_of(main_source, "int local_value", "g_shared");
        let from_lib = state.goto_definition(definition_params(&main_uri, line, character));
        assert_eq!(location_paths(from_lib), vec!["lib.cin"]);

        // Global variable from another file in the workspace.
        let (line, character) = pos_of(main_source, "int local_value", "g_other");
        let from_other = state.goto_definition(definition_params(&main_uri, line, character));
        assert_eq!(location_paths(from_other), vec!["other.cin"]);

        // Local variable in the same file.
        let (line, character) = pos_of(main_source, "write(", "local_value");
        let response = state.goto_definition(definition_params(&main_uri, line, character));
        let Some(GotoDefinitionResponse::Array(locations)) = response else {
            panic!("expected a local definition, got {response:?}");
        };
        assert_eq!(location_paths(Some(GotoDefinitionResponse::Array(locations.clone()))), vec!["main.can"]);
        let (decl_line, _) = pos_of(main_source, "int local_value", "local_value");
        assert_eq!(locations[0].range.start.line, decl_line);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
