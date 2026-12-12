//! Syntactic hints only. Never run build scripts, procedural macros or Cargo metadata.
use super::Symbol;
use std::collections::BTreeSet;
use syn::{
    Expr, Item, Type,
    visit::{self, Visit},
};

pub(super) fn parse(text: &str) -> Result<Vec<Symbol>, String> {
    let file = syn::parse_file(text).map_err(|e| e.to_string())?;
    let mut visitor = Definitions::default();
    visitor.visit_file(&file);
    Ok(visitor.symbols)
}

#[derive(Default)]
struct Definitions {
    scope: Vec<String>,
    symbols: Vec<Symbol>,
}

impl Definitions {
    fn add(&mut self, ident: &syn::Ident, kind: &str, mut refs: References) {
        let name = ident.to_string();
        refs.0.remove(&name);
        self.symbols.push(Symbol {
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

    fn function(&mut self, sig: &syn::Signature, body: &syn::Block, kind: &str) {
        let mut refs = References::default();
        refs.visit_signature(sig);
        refs.visit_block(body);
        self.add(&sig.ident, kind, refs);
    }
}

impl<'ast> Visit<'ast> for Definitions {
    fn visit_item(&mut self, item: &'ast Item) {
        let ident = match item {
            Item::Enum(i) => &i.ident,
            Item::Struct(i) => &i.ident,
            Item::Trait(i) => &i.ident,
            Item::Type(i) => &i.ident,
            _ => return visit::visit_item(self, item),
        };
        let mut refs = References::default();
        refs.visit_item(item);
        self.add(ident, "type", refs);
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        self.scope.push(item.ident.to_string());
        visit::visit_item_mod(self, item);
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
        self.function(&item.sig, &item.block, "method");
    }
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let is_test = item
            .attrs
            .iter()
            .any(|a| last(a.path()).as_deref() == Some("test"));
        self.function(
            &item.sig,
            &item.block,
            if is_test { "test" } else { "function" },
        );
    }
}

fn last(path: &syn::Path) -> Option<String> {
    path.segments.last().map(|s| s.ident.to_string())
}

#[derive(Default)]
struct References(BTreeSet<String>);

impl<'ast> Visit<'ast> for References {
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
        visit::visit_expr_path(self, expr);
    }
    fn visit_expr_call(&mut self, expr: &'ast syn::ExprCall) {
        if let Expr::Path(path) = expr.func.as_ref()
            && let Some(name) = last(&path.path)
        {
            self.0.insert(name);
        }
        visit::visit_expr_call(self, expr);
    }
    fn visit_expr_method_call(&mut self, expr: &'ast syn::ExprMethodCall) {
        self.0.insert(expr.method.to_string());
        visit::visit_expr_method_call(self, expr);
    }
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        if !matches!(
            last(&m.path).as_deref(),
            Some("assert" | "assert_eq" | "assert_ne" | "debug_assert" | "matches")
        ) {
            return;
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
        .unwrap();
        assert_eq!(s[1].qualified, "Flag::enabled");
        assert_eq!(s[2].qualified, "tests::example");
        assert_eq!(s[2].uses, ["Flag".into(), "enabled".into()].into());
        assert!(parse("fn {}").is_err());
    }
}
