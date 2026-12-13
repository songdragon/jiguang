//! A covered leaf name is not a binding. Only direct, unambiguous calls to
//! the selected free function can inherit its argument and result contracts.
use super::*;
use quote::ToTokens;
use syn::{Expr, FnArg, Item, ItemFn, Pat, Type, UseTree, visit::Visit};

#[derive(Debug, Serialize)]
pub(super) struct Entry {
    pub file: String,
    pub symbol: String,
    pub signature: String,
    pub parameters: Vec<(String, String)>,
    pub result: String,
    pub calls: BTreeSet<String>,
    pub existing: Vec<Vec<Value>>,
}

impl Entry {
    pub fn single(&self) -> Option<&str> {
        match self.parameters.as_slice() {
            [(_, ty)] => Some(ty),
            _ => None,
        }
    }

    pub fn accepts_input(&self, args: &[Value]) -> bool {
        self.parameters.len() == args.len()
            && self
                .parameters
                .iter()
                .zip(args)
                .all(|((_, ty), v)| fits(ty, v))
    }

    pub fn accepts(&self, args: &[Value], expect: &Value) -> bool {
        self.accepts_input(args)
            && !(self.result == "&str" && matches!(expect.as_str(), Some("ok" | "err")))
            && fits(&self.result, expect)
    }
}

pub(super) fn integer(v: &Value) -> Option<i128> {
    v.as_i64()
        .map(i128::from)
        .or_else(|| v.as_u64().map(i128::from))
}

pub(super) fn range(ty: &str) -> Option<std::ops::RangeInclusive<i128>> {
    let (sign, bits) = ty.split_at_checked(1)?;
    let bits = bits.parse::<u32>().ok()?;
    if !matches!(bits, 8 | 16 | 32 | 64) {
        return None;
    }
    let n = 1_i128 << bits;
    match sign {
        "i" => Some(-n / 2..=n / 2 - 1),
        "u" => Some(0..=n - 1),
        _ => None,
    }
}

pub(super) fn fits(ty: &str, v: &Value) -> bool {
    match ty {
        "bool" => v.is_boolean(),
        "&str" => v.is_string(),
        "Result" => matches!(v.as_str(), Some("ok" | "err")),
        _ => range(ty)
            .zip(integer(v))
            .is_some_and(|(r, x)| r.contains(&x)),
    }
}

fn type_name(ty: &Type) -> String {
    let name = ty.to_token_stream().to_string().replace(' ', "");
    if ["Result<", "std::result::Result<", "core::result::Result<"]
        .iter()
        .any(|p| name.starts_with(p))
    {
        return "Result".into();
    }
    name
}

fn parameter(arg: &FnArg) -> Option<(String, String)> {
    let FnArg::Typed(p) = arg else { return None };
    let Pat::Ident(id) = &*p.pat else { return None };
    Some((id.ident.to_string(), type_name(&p.ty)))
}

fn items_at<'a>(mut items: &'a [Item], scope: &str) -> Option<&'a [Item]> {
    for part in scope.split("::").filter(|s| !s.is_empty()) {
        items = items.iter().find_map(|i| match i {
            Item::Mod(m) if m.ident == part => {
                m.content.as_ref().map(|(_, items)| items.as_slice())
            }
            _ => None,
        })?;
    }
    Some(items)
}

fn split(symbol: &str) -> (&str, &str) {
    symbol.rsplit_once("::").unwrap_or(("", symbol))
}

fn locate<'a>(file: &'a syn::File, symbol: &str) -> Option<&'a ItemFn> {
    let (scope, name) = split(symbol);
    let mut found = items_at(&file.items, scope)?
        .iter()
        .filter_map(|i| match i {
            Item::Fn(f) if f.sig.ident == name => Some(f),
            _ => None,
        });
    let item = found.next()?;
    found.next().is_none().then_some(item)
}

#[derive(Default)]
struct Calls {
    shadowed: BTreeSet<String>,
    existing: Vec<(String, Vec<Value>)>,
}
impl<'a> Visit<'a> for Calls {
    fn visit_pat_ident(&mut self, p: &'a syn::PatIdent) {
        self.shadowed.insert(p.ident.to_string());
    }
    fn visit_item(&mut self, _: &'a Item) {
        self.shadowed.insert("*".into());
    }
    fn visit_expr_call(&mut self, expr: &'a syn::ExprCall) {
        let path = expr.func.to_token_stream().to_string().replace(' ', "");
        if let Some(values) = expr
            .args
            .iter()
            .map(super::rules::literal)
            .collect::<Option<Vec<_>>>()
        {
            self.existing.push((path, values));
        }
        syn::visit::visit_expr_call(self, expr);
    }
    fn visit_macro(&mut self, m: &'a syn::Macro) {
        use syn::punctuated::Punctuated;
        if let Ok(args) = m.parse_body_with(Punctuated::<Expr, syn::Token![,]>::parse_terminated) {
            for arg in &args {
                self.visit_expr(arg);
            }
        }
    }
}

fn imported(tree: &UseTree, path: &str, name: &str) -> bool {
    let Some((head, rest)) = path.split_once("::") else {
        return matches!(tree,UseTree::Name(n) if n.ident==name && path==name)
            || matches!(tree,UseTree::Glob(_) if path==name);
    };
    matches!(tree,UseTree::Path(p) if p.ident==head && imported(&p.tree,rest,name))
}

fn library_paths(index: &Knowledge, obs: &Observation, site: &Site) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    for facts in index.files.values().filter(|f| {
        f.package.as_ref().is_some_and(|p| {
            obs.check
                .argv
                .windows(2)
                .any(|w| w[0] == "-p" && w[1] == *p)
        })
    }) {
        for target in facts
            .targets
            .iter()
            .filter(|t| t.file == site.path && t.kind == "lib")
        {
            paths.insert(format!(
                "{}::{}",
                target.name.replace('-', "_"),
                site.symbol
            ));
        }
    }
    paths
}

fn direct_paths(
    index: &Knowledge,
    obs: &Observation,
    site: &Site,
    test: &syn::File,
) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    let (scope, name) = split(&site.symbol);
    let (parent, _) = split(&obs.check.name);
    let test_scope = index.files[&obs.check.file]
        .symbols
        .iter()
        .find(|s| s.kind == "test" && s.line == obs.check.line)
        .map_or(parent, |s| split(&s.qualified).0);
    if site.path == obs.check.file {
        if scope == test_scope {
            paths.insert(name.into());
        }
        if !test_scope.is_empty() && split(test_scope).0 == scope {
            paths.insert(format!("super::{name}"));
        }
        if Path::new(&site.path).ends_with("lib.rs") {
            paths.insert(format!("crate::{}", site.symbol));
        }
    } else {
        paths.extend(library_paths(index, obs, site));
    }
    let scope = items_at(&test.items, test_scope).unwrap_or_default();
    if scope
        .iter()
        .any(|i| matches!(i,Item::Use(u) if paths.iter().any(|p|imported(&u.tree,p,name))))
    {
        paths.insert(name.into());
    }
    paths
}

fn plain_function(owner: &ItemFn) -> bool {
    // Custom attributes may replace the body or signature after parsing.
    owner.attrs.iter().all(|a| {
        ["doc", "inline", "allow", "must_use", "cold", "deprecated"]
            .iter()
            .any(|name| a.path().is_ident(name))
    }) && owner
        .sig
        .inputs
        .iter()
        .all(|arg| matches!(arg,FnArg::Typed(p) if p.attrs.is_empty()))
}

pub(super) fn resolve(
    index: &Knowledge,
    obs: &Observation,
    site: &Site,
    template: &Template,
    source: &syn::File,
    test: &syn::File,
) -> Option<Entry> {
    let owner = locate(source, &site.symbol)?;
    let count = index
        .files
        .values()
        .flat_map(|f| &f.symbols)
        .filter(|s| {
            owner.sig.ident == s.name && matches!(s.kind.as_str(), "function" | "method" | "export")
        })
        .take(2)
        .count();
    if count != 1 || !owner.sig.generics.params.is_empty() || !plain_function(owner) {
        return None;
    }
    let params = owner
        .sig
        .inputs
        .iter()
        .map(parameter)
        .collect::<Option<Vec<_>>>()?;
    let syn::ReturnType::Type(_, out) = &owner.sig.output else {
        return None;
    };
    let mut used = Calls::default();
    let test_name = &index.files[&obs.check.file]
        .symbols
        .iter()
        .find(|s| s.line == obs.check.line && s.kind == "test")?
        .qualified;
    used.visit_block(&locate(test, test_name)?.block);
    let mut calls = direct_paths(index, obs, site, test);
    calls.retain(|p| {
        template.calls().contains(&(p.clone(), params.len()))
            && !used
                .shadowed
                .contains(p.split("::").next().unwrap_or_default())
    });
    if calls.is_empty() || used.shadowed.contains("*") {
        return None;
    }
    let existing = used
        .existing
        .into_iter()
        .filter_map(|(path, args)| calls.contains(&path).then_some(args))
        .collect();
    Some(Entry {
        file: site.path.clone(),
        symbol: site.symbol.clone(),
        signature: owner.sig.to_token_stream().to_string(),
        parameters: params,
        result: type_name(out),
        calls,
        existing,
    })
}

pub(super) fn item<'a>(file: &'a syn::File, entry: &Entry) -> Option<&'a ItemFn> {
    locate(file, &entry.symbol)
}
