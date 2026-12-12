//! Syntactic hints only. Never run build scripts, procedural macros or Cargo metadata.
use super::{Symbol, sha256};
use quote::ToTokens;
use serde::{Deserialize, Serialize};
use syn::spanned::Spanned;

use std::collections::BTreeSet;
use syn::{
    Expr, Item, Type,
    visit::{self, Visit},
};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Signals {
    pub assertions: Vec<String>,
    pub words: BTreeSet<String>,
    pub relative_input: bool,
    pub outcomes: BTreeSet<String>,
    pub requests: BTreeSet<String>,
    pub flags: BTreeSet<String>,
    pub fields: BTreeSet<String>,
    pub literals: BTreeSet<String>,
    pub end: usize,
    pub public: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Module {
    pub name: String,
    pub path: Option<String>,
    pub conditions: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Route {
    pub endpoint: String,
    pub handler: String,
}
fn conditions(attrs: &[syn::Attribute]) -> Vec<String> {
    attrs
        .iter()
        .filter(|a| {
            a.path().is_ident("cfg") || a.path().is_ident("ignore") || a.path().is_ident("cfg_attr")
        })
        .map(|a| a.meta.to_token_stream().to_string())
        .collect()
}
pub(super) fn parse(text: &str) -> Result<Definitions, String> {
    let file = syn::parse_file(text).map_err(|e| e.to_string())?;
    let mut visitor = Definitions::default();
    visitor.visit_file(&file);
    Ok(visitor)
}

#[derive(Default)]
pub(super) struct Definitions {
    scope: Vec<String>,
    cfg: Vec<String>,
    pub symbols: Vec<Symbol>,
    pub modules: Vec<Module>,
    pub routes: Vec<Route>,
}

impl Definitions {
    fn export(&mut self, tree: &syn::UseTree, vis: &syn::Visibility) {
        match tree {
            syn::UseTree::Group(g) => {
                for child in &g.items {
                    self.export(child, vis)
                }
            }
            syn::UseTree::Path(p) => self.export(&p.tree, vis),
            syn::UseTree::Name(n) => self.add(&n.ident, "export", References::default(), tree, vis),
            syn::UseTree::Rename(n) => {
                self.add(&n.rename, "export", References::default(), tree, vis)
            }
            _ => {}
        }
    }
    fn add(
        &mut self,
        ident: &syn::Ident,
        kind: &str,
        mut refs: References,
        node: &impl ToTokens,
        vis: &syn::Visibility,
    ) {
        let name = ident.to_string();
        refs.0.remove(&name);
        self.routes.append(&mut refs.2);
        refs.1.public = matches!(vis, syn::Visibility::Public(_));
        refs.1.end = node.span().end().line;
        if kind == "test" {
            refs.1.words = terms(&name).collect();
        } else {
            refs.1.words.extend(terms(&name));
        }
        self.symbols.push(Symbol {
            digest: sha256(node.to_token_stream().to_string().as_bytes()),
            signals: refs.1,
            conditions: self.cfg.clone(),
            qualified: self
                .scope
                .iter()
                .chain(std::iter::once(&name))
                .cloned()
                .collect::<Vec<_>>()
                .join("::"),
            name,
            line: ident.span().start().line,
            kind: kind.into(),
            uses: refs.0,
        });
    }

    fn function(
        &mut self,
        vis: &syn::Visibility,
        sig: &syn::Signature,
        body: &syn::Block,
        kind: &str,
        item: &impl ToTokens,
    ) {
        let mut refs = References::default();
        refs.visit_signature(sig);
        refs.visit_block(body);
        self.add(&sig.ident, kind, refs, item, vis);
    }
}

impl<'ast> Visit<'ast> for Definitions {
    fn visit_item(&mut self, item: &'ast Item) {
        let (ident, vis) = match item {
            Item::Enum(i) => (&i.ident, &i.vis),
            Item::Struct(i) => (&i.ident, &i.vis),
            Item::Trait(i) => (&i.ident, &i.vis),
            Item::Type(i) => (&i.ident, &i.vis),
            _ => return visit::visit_item(self, item),
        };
        let mut refs = References::default();
        refs.visit_item(item);
        self.add(ident, "type", refs, item, vis);
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        if !matches!(item.vis, syn::Visibility::Inherited) {
            self.export(&item.tree, &item.vis);
        }
    }
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let depth = self.cfg.len();
        self.cfg.extend(conditions(&item.attrs));
        if item.content.is_none() {
            let path = item
                .attrs
                .iter()
                .find(|a| a.path().is_ident("path"))
                .and_then(|a| {
                    let syn::Meta::NameValue(v) = &a.meta else {
                        return None;
                    };
                    text_literal(&v.value)
                });
            let mut parts = self.scope.clone();
            parts.push(item.ident.to_string());
            self.modules.push(Module {
                name: parts.join("::"),
                path,
                conditions: self.cfg.clone(),
            });
        }
        self.scope.push(item.ident.to_string());
        visit::visit_item_mod(self, item);
        self.cfg.truncate(depth);
        self.scope.pop();
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let owner = match item.self_ty.as_ref() {
            Type::Path(p) => last(&p.path),
            _ => None,
        }
        .unwrap_or_else(|| "impl".into());
        self.scope.push(owner);
        visit::visit_item_impl(self, item);
        self.scope.pop();
    }
    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.function(&item.vis, &item.sig, &item.block, "method", item);
    }
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let is_test = item
            .attrs
            .iter()
            .any(|a| last(a.path()).as_deref() == Some("test"));
        let depth = self.cfg.len();
        self.cfg.extend(conditions(&item.attrs));
        self.function(
            &item.vis,
            &item.sig,
            &item.block,
            if is_test { "test" } else { "function" },
            item,
        );
        self.cfg.truncate(depth);
    }
}

fn last(path: &syn::Path) -> Option<String> {
    path.segments.last().map(|s| s.ident.to_string())
}

#[derive(Default)]
struct References(BTreeSet<String>, Signals, Vec<Route>);

fn text_literal(expr: &Expr) -> Option<String> {
    if let Expr::Lit(l) = expr
        && let syn::Lit::Str(s) = &l.lit
    {
        Some(s.value())
    } else {
        None
    }
}
fn method(name: &str) -> bool {
    matches!(
        name,
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options"
    )
}
fn record_route(expr: &Expr, path: &str, routes: &mut Vec<Route>) {
    let (verb, args) = match expr {
        Expr::Call(c) => {
            let Expr::Path(p) = c.func.as_ref() else {
                return;
            };
            (last(&p.path).unwrap_or_default(), &c.args)
        }
        Expr::MethodCall(c) => {
            record_route(&c.receiver, path, routes);
            (c.method.to_string(), &c.args)
        }
        _ => return,
    };
    if method(&verb)
        && let Some(Expr::Path(p)) = args.first()
    {
        routes.push(Route {
            endpoint: format!("{} {}", verb.to_uppercase(), path),
            handler: p
                .path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect::<Vec<_>>()
                .join("::"),
        });
    }
}

// Terms are a ranking hint only. Never store free-form strings from literals.
fn terms(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 4 && w.len() <= 40)
        .map(|w| w.to_ascii_lowercase())
        .filter(|w| {
            !matches!(
                w.as_str(),
                "with"
                    | "without"
                    | "from"
                    | "some"
                    | "self"
                    | "that"
                    | "this"
                    | "when"
                    | "before"
                    | "after"
                    | "only"
                    | "into"
                    | "then"
                    | "does"
                    | "than"
                    | "have"
                    | "must"
                    | "same"
                    | "result"
                    | "string"
                    | "clone"
                    | "option"
                    | "true"
                    | "false"
                    | "else"
                    | "return"
                    | "none"
            )
        })
        .map(|term| match term.as_str() {
            "failed" | "fails" | "refused" | "rejected" | "failure" | "rejects" | "error" => {
                "fail".into()
            }
            "writes" | "write" | "edited" | "edits" | "writing" | "patch" => "edit".into(),
            "passing" | "passed" | "passes" => "pass".into(),
            "resumes" | "resumed" => "resume".into(),
            "verification" | "checks" | "verify" | "verified" => "check".into(),
            _ => term,
        })
}
impl<'ast> Visit<'ast> for References {
    fn visit_ident(&mut self, id: &'ast syn::Ident) {
        self.1.words.extend(terms(&id.to_string()));
    }
    fn visit_field(&mut self, f: &'ast syn::Field) {
        if let Some(name) = &f.ident
            && f.attrs.iter().any(|a| {
                a.path().is_ident("arg")
                    && a.meta
                        .to_token_stream()
                        .to_string()
                        .split(|c: char| !c.is_alphanumeric())
                        .any(|s| s == "long")
            })
        {
            self.1
                .flags
                .insert(format!("--{}", name.to_string().replace('_', "-")));
        }
        visit::visit_field(self, f);
    }
    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        self.type_reference(&ty.path);
        visit::visit_type_path(self, ty);
    }
    fn visit_expr_struct(&mut self, expr: &'ast syn::ExprStruct) {
        self.type_reference(&expr.path);
        visit::visit_expr_struct(self, expr);
    }
    fn visit_expr_path(&mut self, expr: &'ast syn::ExprPath) {
        self.type_reference(&expr.path);
        if expr.path.segments.len() >= 2
            && let Some(v) = last(&expr.path)
            && v.starts_with(char::is_uppercase)
        {
            self.1.outcomes.insert(v.to_ascii_lowercase());
        }
        visit::visit_expr_path(self, expr);
    }
    fn visit_expr_call(&mut self, expr: &'ast syn::ExprCall) {
        if let Expr::Path(path) = expr.func.as_ref()
            && let Some(name) = last(&path.path)
        {
            if method(&name)
                && let Some(path) = expr.args.first().and_then(text_literal)
                && path.starts_with('/')
            {
                self.1
                    .requests
                    .insert(format!("{} {path}", name.to_uppercase()));
            }
            self.0.insert(name);
        }
        visit::visit_expr_call(self, expr);
    }
    fn visit_expr_method_call(&mut self, expr: &'ast syn::ExprMethodCall) {
        if expr.method == "route"
            && let Some(path) = expr.args.first().and_then(text_literal)
            && let Some(handler) = expr.args.get(1)
        {
            record_route(handler, &path, &mut self.2);
        }
        self.0.insert(expr.method.to_string());
        visit::visit_expr_method_call(self, expr);
    }
    fn visit_member(&mut self, m: &'ast syn::Member) {
        if let syn::Member::Named(id) = m {
            self.1.fields.insert(id.to_string());
        }
    }
    fn visit_lit_str(&mut self, s: &'ast syn::LitStr) {
        let v = s.value();
        if v.len() <= 40 && v.len() >= 3 && v.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
            self.1.outcomes.insert(v.clone());
        }
        self.1.add_diagnostic_terms(&v);
        if v.starts_with("--")
            && v.len() <= 80
            && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            self.1.flags.insert(v.clone());
        }
        if !v.is_empty() && v.len() <= 100 {
            self.1
                .literals
                .insert(sha256(v.as_bytes())[..16].to_owned());
        }
    }
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        if last(&m.path).as_deref() == Some("json") {
            self.1.relative_input |= m.tokens.to_string().contains("\".\"");
        }
        if !matches!(
            last(&m.path).as_deref(),
            Some("assert" | "assert_eq" | "assert_ne" | "matches")
        ) {
            return;
        }
        if last(&m.path).as_deref() != Some("matches") {
            self.1
                .assertions
                .push(sha256(m.to_token_stream().to_string().as_bytes()));
        }
        let parser = syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated;
        if let Ok(args) = m.parse_body_with(parser) {
            for arg in args {
                self.visit_expr(&arg);
            }
        }
    }
}

impl References {
    fn type_reference(&mut self, path: &syn::Path) {
        // In Action::Context, Context is a variant, not a use of a type named Context.
        if let Some(seg) = path
            .segments
            .iter()
            .find(|s| s.ident.to_string().starts_with(char::is_uppercase))
            && seg.ident != "Self"
        {
            self.0.insert(seg.ident.to_string());
        }
    }
}

impl Signals {
    fn add_diagnostic_terms(&mut self, v: &str) {
        if v.len() <= 256
            && v.contains(' ')
            && v.chars()
                .all(|c| c.is_ascii_alphanumeric() || " .,:-".contains(c))
        {
            // Retain only engineering terms from diagnostic strings, never payloads.
            self.words.extend(terms(v).filter(|term| {
                matches!(
                    term.as_str(),
                    "fail"
                        | "pass"
                        | "edit"
                        | "check"
                        | "resume"
                        | "snapshot"
                        | "repair"
                        | "budget"
                        | "command"
                        | "workspace"
                        | "request"
                        | "tool"
                        | "input"
                        | "output"
                        | "permission"
                        | "grant"
                        | "conflict"
                        | "evidence"
                        | "source"
                        | "file"
                )
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn follows_methods_types_and_asserts_but_not_comments_or_strings() {
        let s = parse(
            r#"
            struct Flag;
            impl Flag { fn enabled(&self)->bool { check() } }
            mod tests { #[test] fn example() { assert!(Flag.enabled()); let _="not_code()"; } }
        "#,
        )
        .unwrap()
        .symbols;
        assert_eq!(s[1].qualified, "Flag::enabled");
        assert_eq!(s[2].qualified, "tests::example");
        assert_eq!(s[2].uses, ["Flag".into(), "enabled".into()].into());
        assert!(parse("fn {}").is_err());
    }
}
