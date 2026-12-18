use std::collections::{HashMap, HashSet};

use ruff_python_ast::token::TokenKind;
use ruff_python_ast::visitor::source_order::{SourceOrderVisitor, walk_expr, walk_stmt};
use ruff_python_ast::{
    Comprehension, ExceptHandler, Expr, ExprCall, ExprContext, Parameters, Pattern, Stmt,
    StmtClassDef, StmtFunctionDef,
};
use ruff_text_size::Ranged;

use super::{IPC_KEY_PREFIX, PRIVATE_IPC_DETAIL, SourceCheck, private_ipc_key};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Binding<'ast> {
    Module(&'ast str),
    Member(&'ast str, &'ast str),
    Local,
}

#[derive(Default)]
struct Scope<'ast> {
    names: HashMap<&'ast str, Binding<'ast>>,
    globals: HashSet<&'ast str>,
    wildcard: bool,
    class: bool,
}

fn function_header<'ast>(visitor: &mut impl SourceOrderVisitor<'ast>, node: &'ast StmtFunctionDef) {
    for decorator in &node.decorator_list {
        visitor.visit_decorator(decorator);
    }
    if let Some(parameters) = &node.type_params {
        visitor.visit_type_params(parameters);
    }
    visitor.visit_parameters(&node.parameters);
    if let Some(returns) = &node.returns {
        visitor.visit_annotation(returns);
    }
}

fn class_header<'ast>(visitor: &mut impl SourceOrderVisitor<'ast>, node: &'ast StmtClassDef) {
    for decorator in &node.decorator_list {
        visitor.visit_decorator(decorator);
    }
    if let Some(parameters) = &node.type_params {
        visitor.visit_type_params(parameters);
    }
    if let Some(arguments) = &node.arguments {
        visitor.visit_arguments(arguments);
    }
}

impl<'ast> Scope<'ast> {
    fn bind(&mut self, name: &'ast str, binding: Binding<'ast>) {
        self.names
            .entry(name)
            .and_modify(|old| {
                if *old != binding {
                    *old = Binding::Local;
                }
            })
            .or_insert(binding);
    }

    fn parameters(&mut self, parameters: &'ast Parameters) {
        for parameter in parameters.iter() {
            self.bind(parameter.name().as_str(), Binding::Local);
        }
    }

    fn binding(&self, name: &str) -> Option<Binding<'ast>> {
        if self.wildcard {
            return Some(Binding::Local);
        }
        self.names.get(name).copied()
    }
}

// Collect bindings owned by this block. Nested bodies get their own pass, so a reference
// sees lexical bindings regardless of statement order without tracking assignments at runtime.
impl<'ast> SourceOrderVisitor<'ast> for Scope<'ast> {
    fn visit_stmt(&mut self, stmt: &'ast Stmt) {
        match stmt {
            Stmt::FunctionDef(node) => {
                self.bind(node.name.as_str(), Binding::Local);
                function_header(self, node);
            }
            Stmt::ClassDef(node) => {
                self.bind(node.name.as_str(), Binding::Local);
                class_header(self, node);
            }
            Stmt::Import(node) => {
                for alias in &node.names {
                    let module = alias.name.as_str();
                    let root = module.split('.').next().unwrap_or(module);
                    let (local, imported) = alias
                        .asname
                        .as_ref()
                        .map_or((root, root), |name| (name.as_str(), module));
                    self.bind(local, Binding::Module(imported));
                }
            }
            Stmt::ImportFrom(node) => {
                for alias in &node.names {
                    let member = alias.name.as_str();
                    if member == "*" {
                        self.wildcard = true;
                        continue;
                    }
                    let local = alias.asname.as_ref().map_or(member, |name| name.as_str());
                    let binding = match (node.level, &node.module) {
                        (0, Some(module)) => Binding::Member(module.as_str(), member),
                        _ => Binding::Local,
                    };
                    self.bind(local, binding);
                }
            }
            Stmt::Global(node) => self
                .globals
                .extend(node.names.iter().map(|name| name.as_str())),
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &'ast Expr) {
        match expr {
            Expr::Lambda(node) => {
                if let Some(parameters) = &node.parameters {
                    self.visit_parameters(parameters);
                }
            }
            Expr::Name(node) if node.ctx != ExprContext::Load => {
                self.bind(node.id.as_str(), Binding::Local);
            }
            _ => walk_expr(self, expr),
        }
    }

    fn visit_comprehension(&mut self, node: &'ast Comprehension) {
        // Comprehension targets are local to the comprehension. Walrus expressions
        // in its other expressions still bind in the enclosing function or module.
        self.visit_expr(&node.iter);
        for condition in &node.ifs {
            self.visit_expr(condition);
        }
    }

    fn visit_except_handler(&mut self, node: &'ast ExceptHandler) {
        let ExceptHandler::ExceptHandler(handler) = node;
        if let Some(name) = &handler.name {
            self.bind(name.as_str(), Binding::Local);
        }
        ruff_python_ast::visitor::source_order::walk_except_handler(self, node);
    }

    fn visit_pattern(&mut self, pattern: &'ast Pattern) {
        let name = match pattern {
            Pattern::MatchAs(node) => &node.name,
            Pattern::MatchStar(node) => &node.name,
            Pattern::MatchMapping(node) => &node.rest,
            _ => &None,
        };
        if let Some(name) = name {
            self.bind(name.as_str(), Binding::Local);
        }
        ruff_python_ast::visitor::source_order::walk_pattern(self, pattern);
    }
}

struct Check<'a, 'src, 'ast> {
    source: &'a mut SourceCheck<'src>,
    depth: usize,
    scopes: Vec<Scope<'ast>>,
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
    fn binding(&self, name: &str) -> Option<Binding<'ast>> {
        for (index, scope) in self.scopes.iter().enumerate().rev() {
            // A class namespace is visible in its body, but is not an enclosing
            // lexical scope for methods, nested classes, or comprehensions.
            if scope.class && index + 1 != self.scopes.len() {
                continue;
            }
            if let Some(binding) = scope.binding(name) {
                return Some(binding);
            }
            if index > 0 && scope.globals.contains(name) {
                return self.scopes[0].binding(name);
            }
        }
        None
    }

    fn qualified(&self, expr: &'ast Expr) -> Option<(&'ast str, &'ast str)> {
        if let Some(id) = name(expr) {
            return match self.binding(id) {
                Some(Binding::Member(module, member)) => Some((module, member)),
                None if matches!(id, "open" | "__import__") => Some(("builtins", id)),
                _ => None,
            };
        }
        let (base, member) = attribute(expr)?;
        match self.binding(name(base)?) {
            Some(Binding::Module(module)) => Some((module, member)),
            _ => None,
        }
    }

    fn os_environ(&self, expr: &'ast Expr) -> bool {
        matches!(self.qualified(expr), Some(("os", "environ" | "environb")))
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
            Some(("builtins", "__import__") | ("importlib", "import_module")) => {
                if args
                    .find_argument_value("name", 0)
                    .and_then(text)
                    .is_some_and(sqlite)
                {
                    self.sqlite(call.start().into());
                }
            }
            Some(("os", "getenv" | "getenvb" | "putenv" | "unsetenv")) => {
                if let Some(key) = args.find_argument_value("key", 0) {
                    self.ipc_argument(key);
                }
            }
            Some(("os", method @ ("open" | "unlink" | "remove"))) => {
                self.path_argument(call, args.find_argument_value("path", 0), method);
            }
            Some(("os", method @ ("rename" | "replace"))) => {
                self.path_argument(call, args.find_argument_value("src", 0), method);
                self.path_argument(call, args.find_argument_value("dst", 1), method);
            }
            Some(("builtins" | "io", "open")) => {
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
                    if self.qualified(&path.func) == Some(("pathlib", "Path")) {
                        self.path_argument(call, path.arguments.args.first(), method);
                    }
                }
            }
            _ => {}
        }
    }

    fn scoped_body(&mut self, mut scope: Scope<'ast>, body: &'ast [Stmt]) {
        scope.visit_body(body);
        self.scopes.push(scope);
        self.visit_body(body);
        self.scopes.pop();
    }

    fn comprehension(
        &mut self,
        generators: &'ast [Comprehension],
        results: impl IntoIterator<Item = &'ast Expr>,
    ) {
        if let Some(first) = generators.first() {
            self.visit_expr(&first.iter);
        }
        let mut scope = Scope::default();
        for generator in generators {
            scope.visit_expr(&generator.target);
        }
        self.scopes.push(scope);
        for (index, generator) in generators.iter().enumerate() {
            if index != 0 {
                self.visit_expr(&generator.iter);
            }
            self.visit_expr(&generator.target);
            for condition in &generator.ifs {
                self.visit_expr(condition);
            }
        }
        for result in results {
            self.visit_expr(result);
        }
        self.scopes.pop();
    }
}

impl<'ast> SourceOrderVisitor<'ast> for Check<'_, '_, 'ast> {
    fn visit_stmt(&mut self, stmt: &'ast Stmt) {
        match stmt {
            Stmt::FunctionDef(node) => {
                function_header(self, node);
                let mut scope = Scope::default();
                scope.parameters(&node.parameters);
                self.scoped_body(scope, &node.body);
                return;
            }
            Stmt::ClassDef(node) => {
                class_header(self, node);
                self.scoped_body(
                    Scope {
                        class: true,
                        ..Scope::default()
                    },
                    &node.body,
                );
                return;
            }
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
            Expr::Lambda(node) => {
                let mut scope = Scope::default();
                if let Some(parameters) = &node.parameters {
                    self.visit_parameters(parameters);
                    scope.parameters(parameters);
                }
                scope.visit_expr(&node.body);
                self.scopes.push(scope);
                self.visit_expr(&node.body);
                self.scopes.pop();
                return;
            }
            Expr::ListComp(node) => return self.comprehension(&node.generators, [&*node.elt]),
            Expr::SetComp(node) => return self.comprehension(&node.generators, [&*node.elt]),
            Expr::Generator(node) => return self.comprehension(&node.generators, [&*node.elt]),
            Expr::DictComp(node) => {
                return self.comprehension(
                    &node.generators,
                    node.key.as_deref().into_iter().chain([&*node.value]),
                );
            }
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
    let mut check = Check {
        source,
        depth,
        scopes: Vec::new(),
    };
    check.scoped_body(Scope::default(), &parsed.syntax().body);
}
