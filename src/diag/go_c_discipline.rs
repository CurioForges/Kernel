//! Go, go.mod and C concrete syntax trees from embedded Tree-sitter grammars.
//! This is a static source check, not Go module resolution or C preprocessing.
use super::{PRIVATE_IPC_DETAIL, SourceCheck, private_ipc_key, variant_domain_root};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};
use tree_sitter::{Language, Node, Parser, Tree};

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    node.children(&mut node.walk()).collect()
}

fn nodes(root: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    let mut stack = vec![root];
    std::iter::from_fn(move || {
        let node = stack.pop()?;
        stack.extend(children(node).into_iter().rev());
        Some(node)
    })
}

fn parse(source: &str, kind: &str) -> Result<Tree, String> {
    let language: Language = match kind {
        "go" => tree_sitter_go::LANGUAGE.into(),
        "gomod" => tree_sitter_gomod_orchard::LANGUAGE.into(),
        _ => tree_sitter_c::LANGUAGE.into(),
    };
    let mut parser = Parser::new();
    parser.set_language(&language).map_err(|e| e.to_string())?;
    parser
        .parse(source, None)
        .ok_or_else(|| "no syntax tree".into())
}

fn text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    node.utf8_text(source.as_bytes()).unwrap_or_default()
}

// Tree-sitter has already identified a literal. Decode the common interpreted
// spelling with serde_json and the grammar's raw spelling; don't guess dynamic
// expressions or uncommon language-specific escapes.
fn literal(node: Node<'_>, source: &str) -> Option<String> {
    let raw = text(node, source);
    match node.kind() {
        "raw_string_literal" => Some(raw.strip_prefix('`')?.strip_suffix('`')?.replace('\r', "")),
        "interpreted_string_literal" => serde_json::from_str(raw).ok(),
        "string_literal" => {
            let start = raw.find('"')?;
            serde_json::from_str(&raw[start..]).ok()
        }
        "system_lib_string" => Some(raw.strip_prefix('<')?.strip_suffix('>')?.into()),
        _ => None,
    }
}

fn manifest_text(node: Node<'_>, source: &str) -> Option<String> {
    let raw = text(node, source);
    if raw.starts_with('"') {
        serde_json::from_str(raw).ok()
    } else if raw.starts_with('`') {
        Some(raw.strip_prefix('`')?.strip_suffix('`')?.into())
    } else if !raw.is_empty() {
        Some(raw.into())
    } else {
        None
    }
}

fn absolute(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    dunce::canonicalize(&path).unwrap_or_else(|_| {
        let mut out = PathBuf::new();
        for part in path.components() {
            match part {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                _ => out.push(part.as_os_str()),
            }
        }
        out
    })
}

fn nearest_manifest(path: &Path) -> Option<PathBuf> {
    path.parent()?.ancestors().find_map(|dir| {
        let manifest = dir.join("go.mod");
        manifest.is_file().then_some(manifest)
    })
}

fn module_prefix(import: &str, module: &str) -> bool {
    import == module
        || import
            .strip_prefix(module)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

#[derive(Default)]
struct Manifest {
    module: Option<String>,
    // Source of a replacement and its unversioned explicit local directory, if known.
    replace: Vec<(String, Option<PathBuf>)>,
}

fn read_manifest(source: &str, tree: &Tree, path: &Path) -> Manifest {
    let mut manifest = Manifest::default();
    for node in nodes(tree.root_node()) {
        match node.kind() {
            "module_directive" => {
                manifest.module = node.named_child(0).and_then(|n| manifest_text(n, source));
            }
            "replace_spec" => {
                let Some(from) = node
                    .child_by_field_name("from_path")
                    .and_then(|n| manifest_text(n, source))
                else {
                    continue;
                };
                let to = node
                    .child_by_field_name("to_path")
                    .filter(|n| {
                        n.kind() == "file_path"
                            && node.child_by_field_name("from_version").is_none()
                    })
                    .and_then(|n| manifest_text(n, source))
                    .map(|target| absolute(&path.parent().unwrap_or(path).join(target)));
                manifest.replace.push((from, to));
            }
            _ => {}
        }
    }
    manifest
}

pub(super) struct Sources {
    scan_root: PathBuf,
    manifests: BTreeMap<PathBuf, Manifest>,
}

impl Sources {
    pub(super) fn new(target: &Path, files: &BTreeSet<PathBuf>) -> Self {
        let scan_root = absolute(if target.is_dir() {
            target
        } else {
            target.parent().unwrap_or(target)
        });
        let mut paths = BTreeSet::new();
        let mut domains_dirs = BTreeSet::new();
        for file in files {
            let file = absolute(file);
            if file.file_name().is_some_and(|n| n == "go.mod") {
                paths.insert(file.clone());
            }
            if file.extension().is_some_and(|n| n == "go") {
                if let Some(p) = nearest_manifest(&file) {
                    paths.insert(p);
                }
            }
            if (file.extension().is_some_and(|n| n == "go")
                || file.file_name().is_some_and(|n| n == "go.mod"))
                && let Some(dir) = variant_domain_root(&file).and_then(Path::parent)
            {
                domains_dirs.insert(dir.to_path_buf());
            }
        }
        // Only inspect root module declarations of sibling domain directories,
        // not sibling business sources or a remote module cache.
        for dir in domains_dirs {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    if entry.file_type().is_ok_and(|ty| ty.is_dir()) {
                        let manifest = entry.path().join("go.mod");
                        if manifest.is_file() {
                            paths.insert(absolute(&manifest));
                        }
                    }
                }
            }
        }
        let manifests = paths
            .into_iter()
            .filter_map(|path| {
                let source = fs::read_to_string(&path).ok()?;
                let tree = parse(&source, "gomod").ok()?;
                (!tree.root_node().has_error()).then(|| {
                    let info = read_manifest(&source, &tree, &path);
                    (path, info)
                })
            })
            .collect();
        Self {
            scan_root,
            manifests,
        }
    }

    fn root(&self, path: &Path) -> PathBuf {
        if let Some(root) = variant_domain_root(path) {
            return root.to_path_buf();
        }
        if path.extension().is_some_and(|n| n == "go")
            || path.file_name().is_some_and(|n| n == "go.mod")
        {
            if let Some(manifest) = nearest_manifest(path) {
                if let Some(dir) = manifest.parent() {
                    return dir.to_path_buf();
                }
            }
        }
        self.scan_root.clone()
    }

    fn foreign(&self, path: &Path, target: &Path) -> bool {
        let root = self.root(path);
        let target = absolute(target);
        // Only a provably different declared domain is private. Public ABI
        // headers and ordinary shared dependencies outside domains/ are not
        // classified by filename or by a bare parent-directory traversal.
        variant_domain_root(&target).is_some_and(|other| other != root && other.is_dir())
    }

    fn foreign_import(&self, path: &Path, import: &str) -> bool {
        if import.starts_with("./") || import.starts_with("../") {
            return self.foreign(path, &path.parent().unwrap_or(path).join(import));
        }
        if let Some(manifest) = nearest_manifest(path).and_then(|p| self.manifests.get(&p)) {
            let alternatives: Vec<_> = manifest
                .replace
                .iter()
                .filter(|(from, _)| module_prefix(import, from))
                .collect();
            if let Some(length) = alternatives.iter().map(|(from, _)| from.len()).max() {
                let selected: Vec<_> = alternatives
                    .into_iter()
                    .filter(|(from, _)| from.len() == length)
                    .collect();
                // A version-specific replacement can be ambiguous without module
                // resolution; only report paths common to all known candidates.
                return selected
                    .iter()
                    .all(|(_, to)| to.as_ref().is_some_and(|to| self.foreign(path, to)));
            }
        }
        let candidates: Vec<_> = self
            .manifests
            .iter()
            .filter_map(|(file, info)| {
                info.module
                    .as_deref()
                    .filter(|module| module_prefix(import, module))
                    .map(|module| (file, module))
            })
            .collect();
        let Some(length) = candidates.iter().map(|(_, module)| module.len()).max() else {
            return false;
        };
        // Identical module names in separate domains do not establish a unique
        // private source. If our own module is among them, do not guess.
        candidates
            .iter()
            .filter(|(_, module)| module.len() == length)
            .all(|(file, _)| self.foreign(path, file))
    }

    pub(super) fn scan(&self, check: &mut SourceCheck<'_>, kind: &str) {
        // The exact shipped public ABI declaration is not private domain
        // source. Its conditional C++ linkage wrapper straddles preprocessor
        // branches, which a C syntax tree alone cannot preprocess. Match
        // authoritative content, never the filename or a user exemption.
        if kind == "h"
            && check.source.replace("\r\n", "\n")
                == include_str!("../../client/include/atelier.h").replace("\r\n", "\n")
        {
            return;
        }
        let language = match kind {
            "go" => "Go",
            "gomod" => "Go module",
            _ => "C",
        };
        let tree = match parse(check.source, kind) {
            Ok(tree) => tree,
            Err(error) => {
                check.issue(0, "M6", format!("{language} parse error: {error}"));
                return;
            }
        };
        if tree.root_node().has_error() {
            for node in nodes(tree.root_node()).filter(|n| n.is_error() || n.is_missing()) {
                check.issue(
                    node.start_byte() as u32,
                    "M6",
                    format!("{language} parse error: {}", node.kind()),
                );
            }
            return;
        }
        let path = absolute(check.path);
        match kind {
            "gomod" => self.scan_manifest(check, &path, &tree),
            "go" => self.scan_go(check, &path, &tree),
            _ => self.scan_c(check, &path, &tree),
        }
    }

    fn sqlite(check: &mut SourceCheck<'_>, at: Node<'_>) {
        check.issue(at.start_byte() as u32, "M4", "direct SQLite database access in domain code is forbidden; use kernel.storage messages");
    }

    fn ipc(check: &mut SourceCheck<'_>, at: Node<'_>, value: &str) {
        if private_ipc_key(value) {
            check.issue(at.start_byte() as u32, "M5", PRIVATE_IPC_DETAIL);
        }
    }

    fn scan_manifest(&self, check: &mut SourceCheck<'_>, path: &Path, tree: &Tree) {
        for node in nodes(tree.root_node()) {
            if node.kind() == "replace_spec" {
                if let Some(to) = node
                    .child_by_field_name("to_path")
                    .filter(|n| n.kind() == "file_path")
                {
                    if let Some(target) = manifest_text(to, check.source) {
                        if self.foreign(path, &path.parent().unwrap_or(path).join(&target)) {
                            check.issue(
                                to.start_byte() as u32,
                                "M4",
                                format!("Go local replacement references another domain: {target}"),
                            );
                        }
                    }
                }
            } else if node.kind() == "require_spec" {
                if node.next_named_sibling().is_some_and(|comment| {
                    comment.kind() == "comment"
                        && comment.start_position().row == node.end_position().row
                        && text(comment, check.source).trim() == "// indirect"
                }) {
                    continue;
                }
                if let Some(module) = node.named_child(0) {
                    if let Some(name) = manifest_text(module, check.source) {
                        if self.foreign_import(path, &name) {
                            check.issue(
                                module.start_byte() as u32,
                                "M4",
                                format!("Go module requires another domain: {name}"),
                            );
                        }
                    }
                }
            }
        }
    }

    fn scan_go(&self, check: &mut SourceCheck<'_>, path: &Path, tree: &Tree) {
        let mut imports = BTreeMap::new();
        for node in nodes(tree.root_node()).filter(|n| n.kind() == "import_spec") {
            let Some(specifier) = node.child_by_field_name("path") else {
                continue;
            };
            let Some(module) = literal(specifier, check.source) else {
                continue;
            };
            if go_sqlite(&module) {
                Self::sqlite(check, specifier);
            }
            if self.foreign_import(path, &module) {
                check.issue(
                    specifier.start_byte() as u32,
                    "M4",
                    format!("cross-domain Go import '{module}'"),
                );
            }
            let alias = node
                .child_by_field_name("name")
                .map(|n| text(n, check.source).to_owned())
                .unwrap_or_else(|| module.rsplit('/').next().unwrap_or(&module).to_owned());
            if module == "C" {
                if let Some(preamble) = cgo_preamble(node, check.source) {
                    let mut embedded = SourceCheck::new(check.path, &preamble, check.report);
                    match parse(&preamble, "c") {
                        Ok(tree) if !tree.root_node().has_error() => {
                            self.scan_c(&mut embedded, path, &tree)
                        }
                        Ok(tree) => {
                            for node in
                                nodes(tree.root_node()).filter(|n| n.is_error() || n.is_missing())
                            {
                                embedded.issue(
                                    node.start_byte() as u32,
                                    "M6",
                                    format!("C cgo preamble parse error: {}", node.kind()),
                                );
                            }
                        }
                        Err(error) => {
                            embedded.issue(0, "M6", format!("C cgo preamble parse error: {error}"))
                        }
                    }
                }
            }
            if alias != "_" && alias != "." {
                imports.insert(alias, module);
            }
        }
        for call in nodes(tree.root_node()).filter(|n| n.kind() == "call_expression") {
            let Some(function) = call
                .child_by_field_name("function")
                .filter(|n| n.kind() == "selector_expression")
            else {
                continue;
            };
            let Some(operand) = function
                .child_by_field_name("operand")
                .filter(|n| n.kind() == "identifier")
            else {
                continue;
            };
            let Some(field) = function.child_by_field_name("field") else {
                continue;
            };
            let Some(module) = imports.get(text(operand, check.source)).map(String::as_str) else {
                continue;
            };
            let name = text(field, check.source);
            let ipc =
                module == "os" && matches!(name, "Getenv" | "LookupEnv" | "Setenv" | "Unsetenv");
            let sql = module == "database/sql" && name == "Open";
            if !ipc && !sql {
                continue;
            }
            // Avoid guessing a package alias after lexical shadowing. Tree-sitter
            // identifies binding nodes; a possibly shadowed alias is not proof.
            if possibly_shadowed(tree.root_node(), operand, check.source) {
                continue;
            }
            let Some(args) = call.child_by_field_name("arguments") else {
                continue;
            };
            let Some(first) = args.named_child(0) else {
                continue;
            };
            let Some(value) = literal(first, check.source) else {
                continue;
            };
            if ipc {
                Self::ipc(check, first, &value);
            }
            if sql && matches!(value.as_str(), "sqlite" | "sqlite3") {
                Self::sqlite(check, first);
            }
        }
    }

    fn scan_c(&self, check: &mut SourceCheck<'_>, path: &Path, tree: &Tree) {
        for node in nodes(tree.root_node()) {
            if node.kind() == "preproc_include" {
                let Some(include) = node.child_by_field_name("path") else {
                    continue;
                };
                let Some(name) = literal(include, check.source) else {
                    continue;
                };
                if matches!(
                    name.rsplit(['/', '\\']).next(),
                    Some("sqlite3.h" | "sqlite3ext.h")
                ) {
                    Self::sqlite(check, include);
                }
                // Quoted paths are resolved relative to the including file.
                // System include search paths and macros require build context.
                if (include.kind() == "string_literal" || Path::new(&name).is_absolute())
                    && self.foreign(path, &path.parent().unwrap_or(path).join(&name))
                {
                    check.issue(
                        include.start_byte() as u32,
                        "M4",
                        format!("C inclusion references another domain: {name}"),
                    );
                }
            } else if node.kind() == "call_expression" {
                let Some(function) = node
                    .child_by_field_name("function")
                    .filter(|n| n.kind() == "identifier")
                else {
                    continue;
                };
                let name = text(function, check.source);
                if matches!(
                    name,
                    "sqlite3_open"
                        | "sqlite3_open_v2"
                        | "sqlite3_open16"
                        | "sqlite3_prepare"
                        | "sqlite3_prepare_v2"
                        | "sqlite3_prepare_v3"
                        | "sqlite3_exec"
                        | "sqlite3_step"
                ) {
                    Self::sqlite(check, function);
                }
                let key_index = match name {
                    "getenv"
                    | "secure_getenv"
                    | "_wgetenv"
                    | "setenv"
                    | "unsetenv"
                    | "putenv"
                    | "_putenv"
                    | "_wputenv"
                    | "_putenv_s"
                    | "_wputenv_s"
                    | "GetEnvironmentVariable"
                    | "GetEnvironmentVariableA"
                    | "GetEnvironmentVariableW"
                    | "SetEnvironmentVariable"
                    | "SetEnvironmentVariableA"
                    | "SetEnvironmentVariableW" => 0,
                    "_dupenv_s" | "_wdupenv_s" => 2,
                    "getenv_s" | "_wgetenv_s" => 3,
                    _ => continue,
                };
                if let Some(key) = node
                    .child_by_field_name("arguments")
                    .and_then(|n| n.named_child(key_index))
                {
                    if let Some(value) = literal(key, check.source) {
                        Self::ipc(check, key, &value);
                    }
                }
            }
        }
    }
}

// cgo's C preamble is attached to the import "C" declaration. Extract
// only adjacent AST comment nodes, retain line/byte positions, and pass the
// preamble to the same C parser. #cgo build flags are not C source.
fn cgo_preamble(spec: Node<'_>, source: &str) -> Option<String> {
    let declaration = spec.parent().filter(|p| p.kind() == "import_declaration")?;
    let mut next = declaration;
    let mut comments = Vec::new();
    while let Some(comment) = next.prev_named_sibling() {
        if comment.kind() != "comment" || comment.end_position().row + 1 < next.start_position().row
        {
            break;
        }
        comments.push(comment);
        next = comment;
    }
    if comments.is_empty() {
        return None;
    }
    let mut out: Vec<u8> = source.as_bytes()[..declaration.start_byte()]
        .iter()
        .map(|b| if matches!(b, b'\r' | b'\n') { *b } else { b' ' })
        .collect();
    for comment in comments {
        let raw = text(comment, source);
        let start = comment.start_byte();
        let end = comment.end_byte();
        let body_end = if raw.starts_with("/*") {
            end.saturating_sub(2)
        } else {
            end
        };
        if start + 2 <= body_end {
            out[start + 2..body_end].copy_from_slice(&source.as_bytes()[start + 2..body_end]);
        }
    }
    // Preserve newlines and all offsets when excluding cgo build directives.
    for line in out.split_inclusive_mut(|b| *b == b'\n') {
        let is_flag = std::str::from_utf8(line).is_ok_and(|line| {
            line.trim_start()
                .strip_prefix("#cgo")
                .is_some_and(|tail| tail.starts_with(char::is_whitespace))
        });
        if is_flag {
            for byte in line {
                if !matches!(byte, b'\r' | b'\n') {
                    *byte = b' ';
                }
            }
        }
    }
    String::from_utf8(out).ok()
}

fn go_sqlite(package: &str) -> bool {
    [
        "github.com/mattn/go-sqlite3",
        "modernc.org/sqlite",
        "github.com/glebarez/go-sqlite",
        "github.com/glebarez/sqlite",
        "github.com/ncruces/go-sqlite3",
    ]
    .iter()
    .any(|p| module_prefix(package, p))
}

// Conservative syntactic analysis, not a Go typechecker. If a binding with
// this name is present anywhere within the enclosing function, don't assume
// that the selector refers to the imported package.
fn possibly_shadowed(root: Node<'_>, operand: Node<'_>, source: &str) -> bool {
    let name = text(operand, source);
    let mut parent = operand.parent();
    let mut function = None;
    while let Some(node) = parent {
        if matches!(
            node.kind(),
            "function_declaration" | "method_declaration" | "func_literal"
        ) {
            function = Some(node);
        }
        parent = node.parent();
    }
    let area = function.unwrap_or(root);
    nodes(area).any(|node| match node.kind() {
        "parameter_declaration" | "variadic_parameter_declaration" | "var_spec" | "const_spec" => {
            children(node)
                .into_iter()
                .any(|child| child.kind() == "identifier" && text(child, source) == name)
        }
        "short_var_declaration" | "range_clause" => {
            node.child_by_field_name("left").is_some_and(|left| {
                children(left)
                    .into_iter()
                    .any(|child| child.kind() == "identifier" && text(child, source) == name)
            })
        }
        _ => false,
    })
}
