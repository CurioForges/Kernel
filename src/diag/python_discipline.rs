use ruff_python_ast::token::TokenKind;
use ruff_python_ast::visitor::source_order::{SourceOrderVisitor, walk_expr, walk_stmt};
use ruff_python_ast::{Expr, ExprCall, Stmt};
use ruff_text_size::Ranged;

use super::{IPC_KEY_PREFIX, PRIVATE_IPC_DETAIL, SourceCheck, private_ipc_key};

struct Check<'a, 'src, 'ast> {
    source: &'a mut SourceCheck<'src>,
    depth: usize,
    imports: HashMap<&'ast str, (&'ast str, Option<&'ast str>)>,
}

fn name(expr: &Expr) -> Option<&str> {
    Some(expr.as_name_expr()?.id.as_str())
}

fn attribute(expr: &Expr) -> Option<(&Expr, &str)> {
    let node = expr.as_attribute_expr()?;
    Some((&node.value, node.attr.as_str()))
}

fn text(expr: &Expr) -> Option<&str> {
    Some(expr.as_string_literal_expr()?.value.to_str())
}

fn sqlite(module: &str) -> bool {
    module.split('.').next() == Some("sqlite3")
}

impl<'ast> Check<'_, '_, 'ast> {
    fn qualified(&self, expr: &'ast Expr) -> Option<(Option<&'ast str>, &'ast str)> {
        if let Some(id) = name(expr) {
            if let Some(&(module, Some(member))) = self.imports.get(id) {
                return Some((Some(module), member));
            }
            return Some((None, id));
        }
        let (base, member) = attribute(expr)?;
        let id = name(base)?;
        let module = match self.imports.get(id) {
            Some(&(module, None)) => module,
            Some((_, Some(_))) => return None,
            None => id,
        };
        Some((Some(module), member))
    }

    fn os_environ(&self, expr: &'ast Expr) -> bool {
        matches!(
            self.qualified(expr),
            Some((Some("os"), "environ" | "environb"))
        )
    }

    fn sqlite(&mut self, offset: u32) {
        self.source.issue(
            offset,
            "M4",
            "direct sqlite3 access in domain code is forbidden; use kernel.storage messages",
        );
    }

    fn ipc_argument(&mut self, expr: &Expr) {
        if text(expr).is_some_and(private_ipc_key)
            || expr.as_bytes_literal_expr().is_some_and(|literal| {
                literal
                    .value
                    .bytes()
                    .take(IPC_KEY_PREFIX.len())
                    .eq(IPC_KEY_PREFIX.bytes())
            })
        {
            self.source
                .issue(expr.start().into(), "M5", PRIVATE_IPC_DETAIL);
        }
    }

    fn path_argument(&mut self, call: &ExprCall, arg: Option<&Expr>, operation: &str) {
        if let Some(arg) = arg {
            if let Some(path) = text(arg) {
                self.source.file_operation(
                    call.start().into(),
                    arg.start().into(),
                    operation,
                    path,
                );
            }
        }
    }

    fn call(&mut self, call: &'ast ExprCall) {
        let args = &call.arguments;
        match self.qualified(&call.func) {
            Some((None, "__import__") | (Some("importlib"), "import_module")) => {
                if args
                    .find_argument_value("name", 0)
                    .and_then(text)
                    .is_some_and(sqlite)
                {
                    self.sqlite(call.start().into());
                }
            }
            Some((Some("os"), "getenv" | "getenvb" | "putenv" | "unsetenv")) => {
                if let Some(key) = args.find_argument_value("key", 0) {
                    self.ipc_argument(key);
                }
            }
            Some((Some("os"), method @ ("open" | "unlink" | "remove"))) => {
                self.path_argument(call, args.find_argument_value("path", 0), method);
            }
            Some((Some("os"), method @ ("rename" | "replace"))) => {
                self.path_argument(call, args.find_argument_value("src", 0), method);
                self.path_argument(call, args.find_argument_value("dst", 1), method);
            }
            Some((None | Some("builtins" | "io"), "open")) => {
                self.path_argument(call, args.find_argument_value("file", 0), "open");
            }
            _ => {}
        }
        let Some((base, method)) = attribute(&call.func) else {
            return;
        };
        match method {
            "get" | "pop" | "setdefault" if self.os_environ(base) => {
                if let Some(key) = args.find_argument_value("key", 0) {
                    self.ipc_argument(key);
                }
            }
            "open" | "read_text" | "write_text" | "read_bytes" | "write_bytes" => {
                if let Some(path) = base.as_call_expr() {
                    if self.qualified(&path.func) == Some((Some("pathlib"), "Path")) {
                        self.path_argument(call, path.arguments.args.first(), method);
                    }
                }
            }
            _ => {}
        }
    }
}

impl<'ast> SourceOrderVisitor<'ast> for Check<'_, '_, 'ast> {
    fn visit_stmt(&mut self, stmt: &'ast Stmt) {
        match stmt {
            Stmt::Import(node) => {
                for module in &node.names {
                    if sqlite(module.name.as_str()) {
                        self.sqlite(node.range.start().into());
                    }
                }
            }
            Stmt::ImportFrom(node) => {
                let module = node.module.as_ref().map(|name| name.as_str()).unwrap_or("");
                let level = node.level as usize;
                if level == 0 && sqlite(module) {
                    self.sqlite(node.range.start().into());
                }
                if level.saturating_sub(1) > self.depth
                    && module.split('.').next() != Some("atelier_sdk")
                {
                    let target = format!("{}{}", ".".repeat(level), module);
                    self.source.issue(node.range.start().into(), "M4", format!(
                        "cross-domain relative import '{target}' is forbidden; domains must communicate via kernel messages"
                    ));
                }
            }
            _ => {}
        }
        walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'ast Expr) {
        match expr {
            Expr::Call(call) => self.call(call),
            Expr::Subscript(subscript) if self.os_environ(&subscript.value) => {
                self.ipc_argument(&subscript.slice);
            }
            _ => {}
        }
        walk_expr(self, expr);
    }
}

pub(super) fn scan(source: &mut SourceCheck<'_>, depth: usize) {
    let parsed = match ruff_python_parser::parse_module(source.source) {
        Ok(parsed) => parsed,
        Err(error) => {
            source.issue(
                error.location.start().into(),
                "M6",
                format!("Python parse error: {}", error.error),
            );
            return;
        }
    };
    for token in parsed
        .tokens()
        .iter()
        .filter(|token| token.kind() == TokenKind::Comment)
    {
        source.native_comment(token.start().into(), token.end().into());
    }
    let body = &parsed.syntax().body;
    let mut imports = HashMap::new();
    for stmt in body {
        match stmt {
            Stmt::Import(node) => {
                for import in &node.names {
                    let module = import.name.as_str();
                    let local = import.asname.as_ref().map_or(module, |name| name.as_str());
                    imports.insert(local, (module, None));
                }
            }
            Stmt::ImportFrom(node) if node.level == 0 => {
                if let Some(module) = &node.module {
                    for import in &node.names {
                        let member = import.name.as_str();
                        let local = import.asname.as_ref().map_or(member, |name| name.as_str());
                        imports.insert(local, (module.as_str(), Some(member)));
                    }
                }
            }
            _ => {}
        }
    }
    let mut check = Check {
        source,
        depth,
        imports,
    };
    for stmt in body {
        check.visit_stmt(stmt);
    }
}
use std::collections::HashMap;
