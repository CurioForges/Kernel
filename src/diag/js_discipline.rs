use std::collections::HashMap;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::{Scoping, SemanticBuilder, SymbolId};
use oxc_span::{GetSpan, SourceType, Span};

use super::{PRIVATE_IPC_DETAIL, SourceCheck, private_ipc_key};

fn literal<'ast>(expr: &Expression<'ast>) -> Option<(&'ast str, Span)> {
    match expr.without_parentheses() {
        Expression::StringLiteral(lit) => Some((lit.value.as_str(), lit.span)),
        Expression::TemplateLiteral(lit) if lit.expressions.is_empty() => {
            Some((lit.quasis.first()?.value.cooked?.as_str(), lit.span))
        }
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum Native<'ast> {
    Fs,
    FsPromises,
    FileOperation(&'ast str),
    Process,
    Env,
}

impl<'ast> Native<'ast> {
    fn module(name: &str) -> Option<Self> {
        match name {
            "fs" | "node:fs" => Some(Self::Fs),
            "fs/promises" | "node:fs/promises" => Some(Self::FsPromises),
            "process" | "node:process" => Some(Self::Process),
            _ => None,
        }
    }

    fn member(self, name: &'ast str) -> Option<Self> {
        match (self, name) {
            (Self::Process, "env") => Some(Self::Env),
            (Self::Fs, "promises") => Some(Self::FsPromises),
            (Self::Fs | Self::FsPromises, method)
                if matches!(
                    method.strip_suffix("Sync").unwrap_or(method),
                    "open"
                        | "readFile"
                        | "writeFile"
                        | "appendFile"
                        | "createReadStream"
                        | "createWriteStream"
                        | "rm"
                        | "unlink"
                        | "rename"
                        | "stat"
                        | "access"
                ) =>
            {
                Some(Self::FileOperation(method))
            }
            _ => None,
        }
    }
}

struct Bindings<'a, 'ast> {
    scoping: &'a Scoping,
    native: HashMap<SymbolId, Native<'ast>>,
}

impl<'ast> Bindings<'_, 'ast> {
    fn is_require(&self, expr: &Expression<'ast>) -> bool {
        let expr = expr.without_parentheses();
        self.global(expr, "require")
            || expr.as_member_expression().is_some_and(|member| {
                member.static_property_name() == Some("require")
                    && self.global(member.object(), "module")
            })
    }

    fn global(&self, expr: &Expression<'ast>, name: &str) -> bool {
        matches!(expr.without_parentheses(), Expression::Identifier(id)
            if id.name == name && self.symbol(id).is_none())
    }

    fn symbol(&self, id: &IdentifierReference<'ast>) -> Option<SymbolId> {
        self.scoping
            .get_reference(id.reference_id.get()?)
            .symbol_id()
    }

    fn value(&self, expr: &Expression<'ast>) -> Option<Native<'ast>> {
        let expr = expr.without_parentheses();
        match expr {
            Expression::Identifier(id) => match self.symbol(id) {
                Some(symbol) => self.native.get(&symbol).copied(),
                None if id.name == "process" => Some(Native::Process),
                None => None,
            },
            Expression::CallExpression(call) if self.is_require(&call.callee) => {
                Native::module(literal(call.arguments.first()?.as_expression()?)?.0)
            }
            _ => {
                let member = expr.as_member_expression()?;
                self.value(member.object())?
                    .member(member.static_property_name()?)
            }
        }
    }

    fn bind(&mut self, id: &BindingIdentifier<'ast>, native: Native<'ast>) {
        if let Some(symbol) = id.symbol_id.get() {
            if !self.scoping.symbol_is_mutated(symbol)
                && self.scoping.symbol_redeclarations(symbol).is_empty()
            {
                self.native.insert(symbol, native);
            }
        }
    }

    fn bind_pattern(&mut self, pattern: &BindingPattern<'ast>, native: Native<'ast>) {
        match pattern {
            BindingPattern::BindingIdentifier(id) => self.bind(id, native),
            BindingPattern::ObjectPattern(obj) => {
                for property in &obj.properties {
                    if let Some(name) = member_key(&property.key, property.computed) {
                        if let Some(value) = native.member(name) {
                            self.bind_pattern(&property.value, value);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn member_key<'ast>(key: &PropertyKey<'ast>, computed: bool) -> Option<&'ast str> {
    match key {
        PropertyKey::StaticIdentifier(id) if !computed => Some(id.name.as_str()),
        PropertyKey::StringLiteral(str) => Some(str.value.as_str()),
        _ => None,
    }
}

impl<'ast> Visit<'ast> for Bindings<'_, 'ast> {
    fn visit_import_declaration(&mut self, decl: &ImportDeclaration<'ast>) {
        if let (Some(module), Some(specifiers)) =
            (Native::module(decl.source.value.as_str()), &decl.specifiers)
        {
            for specifier in specifiers {
                match specifier {
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(spec) => {
                        self.bind(&spec.local, module)
                    }
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(spec) => {
                        self.bind(&spec.local, module)
                    }
                    ImportDeclarationSpecifier::ImportSpecifier(spec) => {
                        let name = spec.imported.name().as_str();
                        if let Some(value) = module.member(name) {
                            self.bind(&spec.local, value);
                        }
                    }
                }
            }
        }
    }

    fn visit_variable_declarator(&mut self, decl: &VariableDeclarator<'ast>) {
        if let Some(native) = decl.init.as_ref().and_then(|expr| self.value(expr)) {
            self.bind_pattern(&decl.id, native);
        }
        walk::walk_variable_declarator(self, decl);
    }
}

struct Check<'a, 'src, 'ast> {
    source: &'a mut SourceCheck<'src>,
    depth: usize,
    bindings: Bindings<'a, 'ast>,
}

impl Check<'_, '_, '_> {
    fn module(&mut self, specifier: &str, span: Span) {
        if matches!(
            specifier.split('/').next(),
            Some("sqlite3" | "better-sqlite3" | "node:sqlite")
        ) {
            self.source.issue(span.start, "M4", "direct SQLite database access in domain code is forbidden; use kernel.storage messages");
        }
        let mut components = specifier.split(['/', '\\']);
        if !matches!(components.next(), Some("." | "..")) || components.next().is_none() {
            return;
        }
        let mut depth = self.depth as isize;
        let mut left_domain = false;
        for part in specifier.split(['/', '\\']) {
            match part {
                "" | "." => {}
                ".." => {
                    depth -= 1;
                    left_domain |= depth < 0;
                }
                _ => depth += 1,
            }
        }
        let sdk = specifier.split(['/', '\\']).any(|part| {
            matches!(
                part,
                "atelier-sdk"
                    | "atelier_sdk"
                    | "atelier_sdk.js"
                    | "atelier_sdk.mjs"
                    | "atelier_sdk.cjs"
            )
        });
        if left_domain && !sdk {
            self.source.issue(span.start, "M4", format!(
                "cross-domain parent import/require '{specifier}' is forbidden; domains must communicate via kernel messages"
            ));
        }
    }

    fn ipc_key(&mut self, key: &str, span: Span) {
        if private_ipc_key(key) {
            self.source.issue(span.start, "M5", PRIVATE_IPC_DETAIL);
        }
    }
}

impl<'ast> Visit<'ast> for Check<'_, '_, 'ast> {
    fn visit_import_declaration(&mut self, decl: &ImportDeclaration<'ast>) {
        self.module(decl.source.value.as_str(), decl.source.span);
        walk::walk_import_declaration(self, decl);
    }

    fn visit_export_all_declaration(&mut self, decl: &ExportAllDeclaration<'ast>) {
        self.module(decl.source.value.as_str(), decl.source.span);
        walk::walk_export_all_declaration(self, decl);
    }

    fn visit_export_from_declaration(&mut self, decl: &ExportFromDeclaration<'ast>) {
        self.module(decl.source.value.as_str(), decl.source.span);
        walk::walk_export_from_declaration(self, decl);
    }

    fn visit_import_expression(&mut self, expr: &ImportExpression<'ast>) {
        if let Some((source, span)) = literal(&expr.source) {
            self.module(source, span);
        }
        walk::walk_import_expression(self, expr);
    }

    fn visit_call_expression(&mut self, call: &CallExpression<'ast>) {
        if self.bindings.is_require(&call.callee) {
            if let Some((source, span)) = call
                .arguments
                .first()
                .and_then(Argument::as_expression)
                .and_then(literal)
            {
                self.module(source, span);
            }
        }
        if let Some(Native::FileOperation(method)) = self.bindings.value(&call.callee) {
            let paths = if matches!(method, "rename" | "renameSync") {
                2
            } else {
                1
            };
            for argument in call.arguments.iter().take(paths) {
                if let Some((path, span)) = argument.as_expression().and_then(literal) {
                    self.source
                        .file_operation(call.span.start, span.start, method, path);
                }
            }
        }
        walk::walk_call_expression(self, call);
    }

    fn visit_member_expression(&mut self, member: &MemberExpression<'ast>) {
        if matches!(self.bindings.value(member.object()), Some(Native::Env)) {
            if let Some(key) = member.static_property_name() {
                self.ipc_key(key, member.span());
            }
        }
        walk::walk_member_expression(self, member);
    }

    fn visit_variable_declarator(&mut self, decl: &VariableDeclarator<'ast>) {
        if let BindingPattern::ObjectPattern(pattern) = &decl.id {
            if matches!(
                decl.init
                    .as_ref()
                    .and_then(|expr| self.bindings.value(expr)),
                Some(Native::Env)
            ) {
                for property in &pattern.properties {
                    if let Some(key) = member_key(&property.key, property.computed) {
                        self.ipc_key(key, property.span);
                    }
                }
            }
        }
        walk::walk_variable_declarator(self, decl);
    }
}

pub(super) fn scan(source: &mut SourceCheck<'_>, depth: usize, ext: &str) {
    let source_type = match ext {
        "mjs" => SourceType::mjs(),
        "cjs" => SourceType::cjs(),
        _ => SourceType::unambiguous(),
    };
    let allocator = Allocator::default();
    let mut parsed = Parser::new(&allocator, source.source, source_type).parse();
    if ext == "js" && !parsed.diagnostics.is_empty() && parsed.program.source_type.is_script() {
        // The CommonJS wrapper permits top-level return and new.target in .js as well as .cjs.
        let commonjs = Parser::new(&allocator, source.source, SourceType::cjs()).parse();
        if commonjs.diagnostics.is_empty() {
            parsed = commonjs;
        }
    }
    if !parsed.diagnostics.is_empty() {
        for error in parsed.diagnostics {
            let offset = error
                .labels
                .first()
                .map_or(0, |label| label.offset() as u32);
            source.issue(offset, "M6", format!("JavaScript parse error: {error}"));
        }
        return;
    }
    let semantic = SemanticBuilder::new()
        .with_check_syntax_error(true)
        .build(&parsed.program);
    if !semantic.diagnostics.is_empty() {
        for error in semantic.diagnostics {
            let offset = error
                .labels
                .first()
                .map_or(0, |label| label.offset() as u32);
            source.issue(offset, "M6", format!("JavaScript syntax error: {error}"));
        }
        return;
    }
    for comment in &parsed.program.comments {
        source.native_comment(comment.span.start, comment.span.end);
    }
    let mut bindings = Bindings {
        scoping: semantic.semantic.scoping(),
        native: HashMap::new(),
    };
    bindings.visit_program(&parsed.program);
    Check {
        source,
        depth,
        bindings,
    }
    .visit_program(&parsed.program);
}
