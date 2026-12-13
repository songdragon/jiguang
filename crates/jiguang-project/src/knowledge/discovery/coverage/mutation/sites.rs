//! Generate one bounded replacement at a time from a Rust AST. Never interpret
//! a user-supplied replacement or infer a byte span from a line number.
use super::*;
use proc_macro2::Span;
use syn::{
    BinOp, Expr,
    spanned::Spanned,
    visit::{self, Visit},
};

#[derive(Debug, Serialize)]
pub(super) struct Site {
    pub id: String,
    pub path: String,
    pub symbol: String,
    pub line: usize,
    pub column: usize,
    pub anchor: usize,
    pub before: String,
    pub after: String,
    #[serde(skip)]
    digest: String,
    #[serde(skip)]
    start: usize,
}

impl Site {
    pub fn edit(&self) -> ConditionEdit<'_> {
        ConditionEdit {
            path: &self.path,
            digest: &self.digest,
            start: self.start,
            before: &self.before,
            after: &self.after,
        }
    }
}

pub(super) fn candidates(
    ws: &Workspace,
    index: &Knowledge,
    obs: &Observation,
    key: &str,
    filter: Option<&str>,
    work: &WorkControl,
) -> Result<Vec<Site>, String> {
    let mut files: BTreeMap<&str, Vec<&Hit>> = BTreeMap::new();
    for hit in &obs.hits {
        if filter.is_none_or(|s| s == hit.symbol) {
            files.entry(&hit.path).or_default().push(hit);
        }
    }
    let mut sites = vec![];
    for (path, hits) in files {
        work.check()?;
        let facts = index
            .files
            .get(path)
            .ok_or("Coverage file is no longer indexed.")?;
        let source = ws.project_text(Path::new(path))?;
        if sha256(source.as_bytes()) != facts.digest {
            return Err("Changed source. Refresh coverage.".into());
        }
        let syntax = syn::parse_file(&source).map_err(err)?;
        let mut walker = Walker {
            path,
            source: &source,
            digest: &facts.digest,
            key,
            owners: owners(path, facts, &hits),
            sites: &mut sites,
        };
        walker.visit_file(&syntax);
    }
    Ok(sites)
}

// Exclude ambiguous declarations, test helpers and build scripts. Coverage
// already removes lines shared by multiple functions.
fn owners<'a>(path: &str, facts: &Facts, hits: &[&'a Hit]) -> BTreeMap<usize, &'a Hit> {
    let mut owners = BTreeMap::new();
    if Path::new(path).ends_with("build.rs") {
        return owners;
    }
    for hit in hits {
        let mut symbols = facts
            .symbols
            .iter()
            .filter(|s| s.qualified == hit.symbol && s.kind == hit.kind);
        let Some(s) = symbols.next() else { continue };
        if symbols.next().is_none() && s.digest == hit.digest && implementation(path, s) {
            owners.insert(s.line, *hit);
        }
    }
    owners
}

struct Walker<'a> {
    source: &'a str,
    path: &'a str,
    digest: &'a str,
    key: &'a str,
    owners: BTreeMap<usize, &'a Hit>,
    sites: &'a mut Vec<Site>,
}

impl Walker<'_> {
    fn body(&mut self, sig: &syn::Signature, body: &syn::Block) {
        if let Some(&hit) = self.owners.get(&sig.ident.span().start().line) {
            Conditions { walker: self, hit }.visit_block(body);
        }
    }
}

impl<'ast> Visit<'ast> for Walker<'_> {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.body(&item.sig, &item.block);
    }
    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.body(&item.sig, &item.block);
    }
}

struct Conditions<'a, 'b> {
    walker: &'a mut Walker<'b>,
    hit: &'b Hit,
}
impl Conditions<'_, '_> {
    fn record(&mut self, span: Span, anchor: usize, operator: Option<(&str, &str)>) {
        if self.hit.lines.binary_search(&anchor).is_err() {
            return;
        }
        let w = &mut self.walker;
        let range = span.byte_range();
        let Some(before) = w
            .source
            .get(range.clone())
            .filter(|s| !s.is_empty() && s.len() <= 512)
        else {
            return;
        };
        let after = match operator {
            Some((from, to)) if from == before => to.to_owned(),
            Some(_) => return,
            None => format!("!({before})"),
        };
        let id = sha256(
            format!(
                "{}\0{}\0{}\0{}\0{}",
                w.key, w.path, range.start, before, after
            )
            .as_bytes(),
        );
        w.sites.push(Site {
            id: id[..24].into(),
            path: w.path.into(),
            symbol: self.hit.symbol.clone(),
            line: span.start().line,
            column: span.start().column + 1,
            anchor,
            before: before.into(),
            after,
            digest: w.digest.into(),
            start: range.start,
        });
    }
}

impl<'ast> Visit<'ast> for Conditions<'_, '_> {
    // A nested item is not part of the enclosing function's measured body.
    fn visit_item(&mut self, _: &'ast syn::Item) {}
    fn visit_expr_if(&mut self, node: &'ast syn::ExprIf) {
        let span = node.cond.span();
        if !has_binding(&node.cond) {
            self.record(span, span.start().line, None);
        }
        visit::visit_expr_if(self, node);
    }
    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        if let Some(op) = replacement(&node.op)
            && !has_binding(&node.left)
            && !has_binding(&node.right)
        {
            self.record(node.op.span(), node.left.span().start().line, Some(op));
        }
        visit::visit_expr_binary(self, node);
    }
}
fn has_binding(expr: &Expr) -> bool {
    match expr {
        Expr::Let(_) => true,
        Expr::Binary(b) if matches!(b.op, BinOp::And(_)) => {
            has_binding(&b.left) || has_binding(&b.right)
        }
        _ => false,
    }
}

fn replacement(op: &BinOp) -> Option<(&'static str, &'static str)> {
    Some(match op {
        BinOp::And(_) => ("&&", "||"),
        BinOp::Or(_) => ("||", "&&"),
        BinOp::Eq(_) => ("==", "!="),
        BinOp::Ne(_) => ("!=", "=="),
        BinOp::Ge(_) => (">=", ">"),
        BinOp::Gt(_) => (">", ">="),
        BinOp::Le(_) => ("<=", "<"),
        BinOp::Lt(_) => ("<", "<="),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(code: &str, lines: Vec<usize>) -> Vec<Site> {
        let path = "src/lib.rs";
        let facts = crate::knowledge::extract(path, code, sha256(code.as_bytes()));
        let s = &facts.symbols[0];
        let hit = Hit {
            path: path.into(),
            symbol: s.qualified.clone(),
            kind: s.kind.clone(),
            digest: s.digest.clone(),
            first_line: lines[0],
            hit_lines: lines.len(),
            lines,
        };
        let mut sites = vec![];
        Walker {
            path,
            source: code,
            digest: &facts.digest,
            key: "pinned",
            owners: owners(path, &facts, &[&hit]),
            sites: &mut sites,
        }
        .visit_file(&syn::parse_file(code).unwrap());
        sites
    }

    #[test]
    fn unicode_and_multiline_operators_keep_exact_spans_and_source_identity() {
        let code = "fn f(数: usize) -> bool {\n  let _ = \"a <= b\"; 数 >= 1\n      && 数 != 4\n}";
        let sites = collect(code, vec![2, 3]);
        assert_eq!(
            sites.iter().map(|s| s.before.as_str()).collect::<Vec<_>>(),
            ["&&", ">=", "!="]
        );
        for site in sites {
            let edit = site.edit();
            assert_eq!(
                code.get(edit.start..edit.start + edit.before.len()),
                Some(edit.before)
            );
            assert_eq!(site.anchor, if site.before == "!=" { 3 } else { 2 });
        }
    }
    #[test]
    fn skips_unmeasured_lines_tests_macros_nested_items_and_let_conditions() {
        let code = "fn main(){\n if let Some(v) = read() { handle(v); }\n assert!(2 > 1);\n fn inner(){if true {}}\n if cold() { return; }\n}\n#[test] fn t(){if true{}}";
        assert!(collect(code, vec![1, 2, 3, 4, 7]).is_empty());
        let hits = collect(code, vec![5]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].after, "!(cold())");
    }
}
