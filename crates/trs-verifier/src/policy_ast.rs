use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use syn::parse::Parser as _;
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{
    Attribute, Expr, ExprMethodCall, ExprPath, ExprUnsafe, ForeignItem, ImplItem, ImplItemFn, Item,
    ItemFn, ItemForeignMod, ItemImpl, ItemMod, ItemTrait, Macro, Meta, Stmt, Token, TraitItem,
    TraitItemFn,
};

use crate::error::VerifierError;

/// Category of static Rust safety policy violation detected in non-test code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyViolationKind {
    UnwrapCall,
    ExpectCall,
    PanicMacro,
    UnsafeCode,
}

/// A single static safety policy violation with 1-based line number and source excerpt.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PolicyViolation {
    pub kind: PolicyViolationKind,
    pub line: u32,
    pub snippet: String,
}

/// Result of AST-scanning Rust source for non-test `.unwrap()`, `.expect(...)`,
/// panic macros, and `unsafe` constructs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyScanReport {
    pub unwrap_lines: Vec<u32>,
    pub expect_lines: Vec<u32>,
    pub panic_lines: Vec<u32>,
    pub unsafe_lines: Vec<u32>,
    pub violations: Vec<PolicyViolation>,
    pub ast_parse_failed: bool,
}

impl PolicyScanReport {
    /// Returns `true` if any non-test `.unwrap()` or `.expect(...)` call was detected.
    pub fn has_unwrap_or_expect(&self) -> bool {
        !self.unwrap_lines.is_empty() || !self.expect_lines.is_empty()
    }

    /// Returns `true` if any non-test panic macro (`panic!`, `todo!`, `unimplemented!`,
    /// `unreachable!`) was detected.
    pub fn has_panic_macro(&self) -> bool {
        !self.panic_lines.is_empty()
    }

    /// Returns `true` if any non-test `unsafe` construct was detected.
    pub fn has_unsafe(&self) -> bool {
        !self.unsafe_lines.is_empty()
    }

    /// Formats policy violations according to the active enforcement flags.
    pub fn format_violations(
        &self,
        enforce_no_unwrap: bool,
        enforce_zero_unsafe: bool,
    ) -> Vec<String> {
        let mut messages = Vec::new();
        for violation in &self.violations {
            match violation.kind {
                PolicyViolationKind::UnwrapCall if enforce_no_unwrap => {
                    messages.push(format!(
                        "line {}: forbidden `.unwrap()` in non-test code (ZeroUnwrapInLib): {}",
                        violation.line, violation.snippet
                    ));
                }
                PolicyViolationKind::ExpectCall if enforce_no_unwrap => {
                    messages.push(format!(
                        "line {}: forbidden `.expect(...)` in non-test code (ZeroUnwrapInLib): {}",
                        violation.line, violation.snippet
                    ));
                }
                PolicyViolationKind::PanicMacro if enforce_no_unwrap => {
                    messages.push(format!(
                        "line {}: forbidden panic macro in non-test code (NoPanicInLib): {}",
                        violation.line, violation.snippet
                    ));
                }
                PolicyViolationKind::UnsafeCode if enforce_zero_unsafe => {
                    messages.push(format!(
                        "line {}: forbidden `unsafe` in non-test code (ZeroUnsafe): {}",
                        violation.line, violation.snippet
                    ));
                }
                _ => {}
            }
        }
        messages
    }
}

/// Statically scans Rust source via `syn::parse_file` + `syn::visit::Visit` for non-test
/// unwrap/expect calls, panic macros, and Rust 2024 `unsafe` constructs while skipping
/// comments, string literals, `#[cfg(test)]` modules/items, and `#[test]` functions.
///
/// Unparseable syntax does not panic: it sets `ast_parse_failed = true` and returns an empty
/// violation list so `rustc` can report authoritative syntax diagnostics cleanly.
pub fn scan_rust_policy(source: &str) -> PolicyScanReport {
    let Ok(file) = syn::parse_file(source) else {
        return PolicyScanReport {
            unwrap_lines: Vec::new(),
            expect_lines: Vec::new(),
            panic_lines: Vec::new(),
            unsafe_lines: Vec::new(),
            violations: Vec::new(),
            ast_parse_failed: true,
        };
    };

    if has_test_attr(&file.attrs) {
        return PolicyScanReport {
            unwrap_lines: Vec::new(),
            expect_lines: Vec::new(),
            panic_lines: Vec::new(),
            unsafe_lines: Vec::new(),
            violations: Vec::new(),
            ast_parse_failed: false,
        };
    }

    let mut visitor = AstPolicyVisitor {
        lines: source.lines().collect(),
        violations: Vec::new(),
    };
    visitor.visit_file(&file);
    visitor.into_report()
}

/// Recursively scans all `*.rs` files under `project_dir/src/` and returns formatted policy
/// violations prefixed with normalized relative paths (`src/foo.rs:line N: ...`).
pub fn scan_rust_project_policy(
    project_dir: &Path,
    enforce_no_unwrap: bool,
    enforce_zero_unsafe: bool,
) -> Result<Vec<String>, VerifierError> {
    if !enforce_no_unwrap && !enforce_zero_unsafe {
        return Ok(Vec::new());
    }

    let src_dir = project_dir.join("src");
    if !src_dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut rs_files = Vec::new();
    collect_rs_files(&src_dir, &mut rs_files)?;
    rs_files.sort_by(|a, b| {
        normalize_rel_path(project_dir, a).cmp(&normalize_rel_path(project_dir, b))
    });

    let mut all_violations = Vec::new();
    for file_path in rs_files {
        let source = std::fs::read_to_string(&file_path)?;
        let scan = scan_rust_policy(&source);
        let rel = normalize_rel_path(project_dir, &file_path);
        for message in scan.format_violations(enforce_no_unwrap, enforce_zero_unsafe) {
            all_violations.push(format!("{rel}:{message}"));
        }
    }

    Ok(all_violations)
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), VerifierError> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    Ok(())
}

fn normalize_rel_path(base: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(base).unwrap_or(path);
    rel.to_string_lossy().replace('\\', "/")
}

struct AstPolicyVisitor<'a> {
    lines: Vec<&'a str>,
    violations: Vec<PolicyViolation>,
}

impl AstPolicyVisitor<'_> {
    fn record_span(&mut self, kind: PolicyViolationKind, span: proc_macro2::Span) {
        let line = u32::try_from(span.start().line).unwrap_or(u32::MAX);
        let snippet = line
            .checked_sub(1)
            .and_then(|idx| usize::try_from(idx).ok())
            .and_then(|idx| self.lines.get(idx).copied())
            .map_or_else(String::new, |s| s.trim().to_owned());

        self.violations.push(PolicyViolation {
            kind,
            line,
            snippet,
        });
    }

    fn into_report(mut self) -> PolicyScanReport {
        self.violations.sort_by_key(|v| v.line);
        let mut unwrap_lines = Vec::new();
        let mut expect_lines = Vec::new();
        let mut panic_lines = Vec::new();
        let mut unsafe_lines = Vec::new();

        for violation in &self.violations {
            match violation.kind {
                PolicyViolationKind::UnwrapCall => unwrap_lines.push(violation.line),
                PolicyViolationKind::ExpectCall => expect_lines.push(violation.line),
                PolicyViolationKind::PanicMacro => panic_lines.push(violation.line),
                PolicyViolationKind::UnsafeCode => unsafe_lines.push(violation.line),
            }
        }

        PolicyScanReport {
            unwrap_lines,
            expect_lines,
            panic_lines,
            unsafe_lines,
            violations: self.violations,
            ast_parse_failed: false,
        }
    }
}

impl<'ast> Visit<'ast> for AstPolicyVisitor<'_> {
    fn visit_item(&mut self, node: &'ast Item) {
        if has_test_attr(item_attrs(node)) {
            return;
        }
        visit::visit_item(self, node);
    }

    fn visit_impl_item(&mut self, node: &'ast ImplItem) {
        if has_test_attr(impl_item_attrs(node)) {
            return;
        }
        visit::visit_impl_item(self, node);
    }

    fn visit_trait_item(&mut self, node: &'ast TraitItem) {
        if has_test_attr(trait_item_attrs(node)) {
            return;
        }
        visit::visit_trait_item(self, node);
    }

    fn visit_foreign_item(&mut self, node: &'ast ForeignItem) {
        if has_test_attr(foreign_item_attrs(node)) {
            return;
        }
        visit::visit_foreign_item(self, node);
    }

    fn visit_stmt(&mut self, node: &'ast Stmt) {
        if has_test_attr(stmt_attrs(node)) {
            return;
        }
        visit::visit_stmt(self, node);
    }

    fn visit_expr(&mut self, node: &'ast Expr) {
        if has_test_attr(expr_attrs(node)) {
            return;
        }
        visit::visit_expr(self, node);
    }

    fn visit_attribute(&mut self, node: &'ast Attribute) {
        if node.path().is_ident("unsafe") {
            let span = node
                .path()
                .segments
                .first()
                .map_or(node.pound_token.span, |seg| seg.ident.span());
            self.record_span(PolicyViolationKind::UnsafeCode, span);
        }
        visit::visit_attribute(self, node);
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        if let Some(unsafety) = node.sig.unsafety {
            self.record_span(PolicyViolationKind::UnsafeCode, unsafety.span);
        }
        visit::visit_item_fn(self, node);
    }

    fn visit_trait_item_fn(&mut self, node: &'ast TraitItemFn) {
        if let Some(unsafety) = node.sig.unsafety {
            self.record_span(PolicyViolationKind::UnsafeCode, unsafety.span);
        }
        visit::visit_trait_item_fn(self, node);
    }

    fn visit_impl_item_fn(&mut self, node: &'ast ImplItemFn) {
        if let Some(unsafety) = node.sig.unsafety {
            self.record_span(PolicyViolationKind::UnsafeCode, unsafety.span);
        }
        visit::visit_impl_item_fn(self, node);
    }

    fn visit_item_trait(&mut self, node: &'ast ItemTrait) {
        if let Some(unsafety) = node.unsafety {
            self.record_span(PolicyViolationKind::UnsafeCode, unsafety.span);
        }
        visit::visit_item_trait(self, node);
    }

    fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
        if let Some(unsafety) = node.unsafety {
            self.record_span(PolicyViolationKind::UnsafeCode, unsafety.span);
        }
        visit::visit_item_impl(self, node);
    }

    fn visit_item_foreign_mod(&mut self, node: &'ast ItemForeignMod) {
        if let Some(unsafety) = node.unsafety {
            self.record_span(PolicyViolationKind::UnsafeCode, unsafety.span);
        }
        visit::visit_item_foreign_mod(self, node);
    }

    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        if let Some(unsafety) = node.unsafety {
            self.record_span(PolicyViolationKind::UnsafeCode, unsafety.span);
        }
        visit::visit_item_mod(self, node);
    }

    fn visit_expr_unsafe(&mut self, node: &'ast ExprUnsafe) {
        self.record_span(PolicyViolationKind::UnsafeCode, node.unsafe_token.span);
        visit::visit_expr_unsafe(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast ExprMethodCall) {
        if node.method == "unwrap" {
            self.record_span(PolicyViolationKind::UnwrapCall, node.method.span());
        } else if node.method == "expect" {
            self.record_span(PolicyViolationKind::ExpectCall, node.method.span());
        }
        visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_path(&mut self, node: &'ast ExprPath) {
        let is_qualified = node.qself.is_some() || node.path.segments.len() >= 2;
        if is_qualified && let Some(last) = node.path.segments.last() {
            if last.ident == "unwrap" {
                self.record_span(PolicyViolationKind::UnwrapCall, last.ident.span());
            } else if last.ident == "expect" {
                self.record_span(PolicyViolationKind::ExpectCall, last.ident.span());
            }
        }
        visit::visit_expr_path(self, node);
    }

    fn visit_macro(&mut self, node: &'ast Macro) {
        if let Some(last) = node.path.segments.last()
            && matches!(
                last.ident.to_string().as_str(),
                "panic" | "todo" | "unimplemented" | "unreachable"
            )
        {
            self.record_span(PolicyViolationKind::PanicMacro, last.ident.span());
        }
        visit::visit_macro(self, node);
    }
}

fn has_test_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(is_test_attr)
}

fn is_test_attr(attr: &Attribute) -> bool {
    if attr
        .path()
        .segments
        .last()
        .is_some_and(|seg| seg.ident == "test")
    {
        return true;
    }

    if attr.path().is_ident("cfg")
        && let Ok(meta) = attr.parse_args::<Meta>()
    {
        return cfg_meta_requires_test(&meta);
    }

    false
}

fn cfg_meta_requires_test(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path.is_ident("test"),
        Meta::NameValue(_) => false,
        Meta::List(list) => {
            if list.path.is_ident("not") {
                return false;
            }
            let parser = Punctuated::<Meta, Token![,]>::parse_terminated;
            let Ok(nested) = parser.parse2(list.tokens.clone()) else {
                return false;
            };
            if list.path.is_ident("all") {
                nested.iter().any(cfg_meta_requires_test)
            } else if list.path.is_ident("any") {
                !nested.is_empty() && nested.iter().all(cfg_meta_requires_test)
            } else {
                false
            }
        }
    }
}

fn item_attrs(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(i) => &i.attrs,
        Item::Enum(i) => &i.attrs,
        Item::ExternCrate(i) => &i.attrs,
        Item::Fn(i) => &i.attrs,
        Item::ForeignMod(i) => &i.attrs,
        Item::Impl(i) => &i.attrs,
        Item::Macro(i) => &i.attrs,
        Item::Mod(i) => &i.attrs,
        Item::Static(i) => &i.attrs,
        Item::Struct(i) => &i.attrs,
        Item::Trait(i) => &i.attrs,
        Item::TraitAlias(i) => &i.attrs,
        Item::Type(i) => &i.attrs,
        Item::Union(i) => &i.attrs,
        Item::Use(i) => &i.attrs,
        _ => &[],
    }
}

fn impl_item_attrs(item: &ImplItem) -> &[Attribute] {
    match item {
        ImplItem::Const(i) => &i.attrs,
        ImplItem::Fn(i) => &i.attrs,
        ImplItem::Type(i) => &i.attrs,
        ImplItem::Macro(i) => &i.attrs,
        _ => &[],
    }
}

fn trait_item_attrs(item: &TraitItem) -> &[Attribute] {
    match item {
        TraitItem::Const(i) => &i.attrs,
        TraitItem::Fn(i) => &i.attrs,
        TraitItem::Type(i) => &i.attrs,
        TraitItem::Macro(i) => &i.attrs,
        _ => &[],
    }
}

fn foreign_item_attrs(item: &ForeignItem) -> &[Attribute] {
    match item {
        ForeignItem::Fn(i) => &i.attrs,
        ForeignItem::Static(i) => &i.attrs,
        ForeignItem::Type(i) => &i.attrs,
        ForeignItem::Macro(i) => &i.attrs,
        _ => &[],
    }
}

fn stmt_attrs(stmt: &Stmt) -> &[Attribute] {
    match stmt {
        Stmt::Local(local) => &local.attrs,
        Stmt::Macro(mac) => &mac.attrs,
        Stmt::Item(_) | Stmt::Expr(_, _) => &[],
    }
}

fn expr_attrs(expr: &Expr) -> &[Attribute] {
    match expr {
        Expr::Array(e) => &e.attrs,
        Expr::Assign(e) => &e.attrs,
        Expr::Async(e) => &e.attrs,
        Expr::Await(e) => &e.attrs,
        Expr::Binary(e) => &e.attrs,
        Expr::Block(e) => &e.attrs,
        Expr::Break(e) => &e.attrs,
        Expr::Call(e) => &e.attrs,
        Expr::Cast(e) => &e.attrs,
        Expr::Closure(e) => &e.attrs,
        Expr::Const(e) => &e.attrs,
        Expr::Continue(e) => &e.attrs,
        Expr::Field(e) => &e.attrs,
        Expr::ForLoop(e) => &e.attrs,
        Expr::Group(e) => &e.attrs,
        Expr::If(e) => &e.attrs,
        Expr::Index(e) => &e.attrs,
        Expr::Infer(e) => &e.attrs,
        Expr::Let(e) => &e.attrs,
        Expr::Lit(e) => &e.attrs,
        Expr::Loop(e) => &e.attrs,
        Expr::Macro(e) => &e.attrs,
        Expr::Match(e) => &e.attrs,
        Expr::MethodCall(e) => &e.attrs,
        Expr::Paren(e) => &e.attrs,
        Expr::Path(e) => &e.attrs,
        Expr::Range(e) => &e.attrs,
        Expr::RawAddr(e) => &e.attrs,
        Expr::Reference(e) => &e.attrs,
        Expr::Repeat(e) => &e.attrs,
        Expr::Return(e) => &e.attrs,
        Expr::Struct(e) => &e.attrs,
        Expr::Try(e) => &e.attrs,
        Expr::TryBlock(e) => &e.attrs,
        Expr::Tuple(e) => &e.attrs,
        Expr::Unary(e) => &e.attrs,
        Expr::Unsafe(e) => &e.attrs,
        Expr::While(e) => &e.attrs,
        Expr::Yield(e) => &e.attrs,
        _ => &[],
    }
}
