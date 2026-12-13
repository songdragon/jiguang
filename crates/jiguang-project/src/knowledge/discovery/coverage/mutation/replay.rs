//! The model supplies data. Only names already invoked in the selected test
//! can become call sites. Rust statements and the insertion point are local.
use super::*;
use serde_json::Value;
use syn::{
    Expr, ItemFn, Stmt,
    visit::{self, Visit},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Case {
    pub call: String,
    pub args: Vec<Value>,
    pub fixture: Option<Fixture>,
    pub expect: Value,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Fixture {
    field: String,
    value: Value,
    method: String,
}

#[derive(Default, Serialize)]
struct Calls {
    // Include the arity. Never choose overloads or commands on the model's behalf.
    functions: BTreeSet<(String, usize)>,
    methods: BTreeSet<String>,
}

impl<'a> Visit<'a> for Calls {
    fn visit_expr_call(&mut self, expr: &'a syn::ExprCall) {
        if let Expr::Path(p) = expr.func.as_ref()
            && p.qself.is_none()
            && p.path.leading_colon.is_none()
            && p.path.segments.iter().all(|s| s.arguments.is_empty())
        {
            let name = p
                .path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect::<Vec<_>>()
                .join("::");
            self.functions.insert((name, expr.args.len()));
        }
        visit::visit_expr_call(self, expr);
    }

    fn visit_expr_method_call(&mut self, expr: &'a syn::ExprMethodCall) {
        if expr.args.is_empty() {
            self.methods.insert(expr.method.to_string());
        }
        visit::visit_expr_method_call(self, expr);
    }

    fn visit_item(&mut self, _: &'a syn::Item) {}

    fn visit_macro(&mut self, node: &'a syn::Macro) {
        use syn::punctuated::Punctuated;
        if ["assert", "assert_eq", "assert_ne"]
            .iter()
            .any(|name| node.path.is_ident(name))
            && let Ok(args) =
                node.parse_body_with(Punctuated::<Expr, syn::Token![,]>::parse_terminated)
        {
            for expr in &args {
                self.visit_expr(expr);
            }
        }
    }
}

#[derive(Serialize)]
pub(super) struct Template {
    file: String,
    test: String,
    calls: Calls,
    helpers: Vec<String>,
    #[serde(skip)]
    digest: String,
    #[serde(skip)]
    close: usize,
    #[serde(skip)]
    line: usize,
    #[serde(skip)]
    indent: String,
    #[serde(skip)]
    prefix: String,
}

pub(super) struct Insertion {
    pub case: Case,
    pub text: String,
    pub assertion: usize,
    pub added_lines: usize,
}

impl Template {
    pub fn load(ws: &Workspace, index: &Knowledge, obs: &Observation) -> Result<Self, String> {
        let check = &obs.check;
        let source = ws.project_text(Path::new(&check.file))?;
        let facts = &index.files[&check.file];
        if sha256(source.as_bytes()) != facts.digest {
            return Err("Test source changed.".into());
        }
        let mut template = Self::parse(&source, &check.file, check.line)?;
        template.bind(facts, obs, &source);
        if template.calls.functions.is_empty() {
            return Err("No observed workspace call to replay.".into());
        }
        Ok(template)
    }

    fn bind(&mut self, facts: &Facts, obs: &Observation, source: &str) {
        // A name in a test alone is insufficient. Restrict replays to observed
        // workspace functions or a local fixture plus an observed method.
        let names = obs
            .hits
            .iter()
            .filter_map(|h| h.symbol.split("::").last())
            .collect::<BTreeSet<_>>();
        self.calls
            .methods
            .retain(|name| names.contains(name.as_str()));
        let helpers = &mut self.helpers;
        let mut local = BTreeSet::new();
        for s in &facts.symbols {
            if s.kind == "function"
                && self.calls.functions.contains(&(s.name.clone(), 0))
                && helpers.len() < 3
                && s.signals.end.saturating_sub(s.line) < 48
            {
                local.insert(s.name.as_str());
                helpers.push(lines(source, s.line, s.signals.end));
            }
        }
        self.calls.functions.retain(|(path, arity)| {
            let leaf = path.rsplit("::").next().unwrap_or_default();
            names.contains(leaf)
                || (*arity == 0 && local.contains(path.as_str()) && !self.calls.methods.is_empty())
        });
    }

    fn parse(source: &str, path: &str, line: usize) -> Result<Self, String> {
        let tree = syn::parse_file(source).map_err(err)?;
        let mut f = FindTest(line, vec![]);
        f.visit_file(&tree);
        let [item] = f.1.as_slice() else {
            return Err("Test function not uniquely located.".into());
        };
        if !item.attrs.iter().any(|a| a.path().is_ident("test"))
            || item.attrs.iter().any(|a| a.path().is_ident("should_panic"))
            || !matches!(item.sig.output, syn::ReturnType::Default)
        {
            return Err("Expected a plain Rust unit test returning ().".into());
        }
        let mut calls = Calls::default();
        calls.visit_block(&item.block);
        if calls.functions.is_empty() {
            return Err("No replayable function call in this test.".into());
        }
        let brace = item.block.brace_token.span.close();
        let close = brace.byte_range().start;
        let last = source[..close].rsplit('\n').next().unwrap_or_default();
        let mut prefix = String::new();
        if let Some(Stmt::Expr(_, None)) = item.block.stmts.last() {
            prefix.push(';');
        }
        let indent = if last.trim().is_empty() && prefix.is_empty() {
            last.to_owned()
        } else {
            prefix.push('\n');
            String::new()
        };
        Ok(Self {
            file: path.into(),
            test: lines(source, line, brace.start().line),
            calls,
            helpers: vec![],
            digest: sha256(source.as_bytes()),
            close,
            line: brace.start().line,
            indent,
            prefix,
        })
    }

    pub fn calls(&self) -> &BTreeSet<(String, usize)> {
        &self.calls.functions
    }

    pub fn candidate(&self, message: &str) -> Result<Insertion, String> {
        if message.len() > 4096 {
            return Err("Supply one small JSON case.".into());
        }
        let case: Case = serde_json::from_str(message).map_err(err)?;
        if !self
            .calls
            .functions
            .contains(&(case.call.clone(), case.args.len()))
        {
            return Err("Use an indexed function with its original argument count.".into());
        }
        let args = case
            .args
            .iter()
            .map(literal)
            .collect::<Result<Vec<_>, _>>()?;
        let mut call = format!("{}({})", case.call, args.join(", "));
        let mut body = vec![];
        if let Some(fixture) = &case.fixture {
            if !self.calls.methods.contains(&fixture.method) || !field_path(&fixture.field) {
                return Err(
                    "Use an existing zero-argument method and a plain field or index.".into(),
                );
            }
            body.push(format!("let mut case = {call};"));
            body.push(format!(
                "case.{} = {};",
                fixture.field,
                literal(&fixture.value)?
            ));
            call = format!("case.{}()", fixture.method);
        }
        let assert = assertion(&call, &case.expect)?;
        let assertion = self.line + self.prefix.matches('\n').count() + body.len();
        body.push(assert);
        let mut text = self.prefix.clone();
        for statement in body {
            text.push_str(&format!("    {statement}\n{}", self.indent));
        }
        text.push('}');
        Ok(Insertion {
            case,
            added_lines: text.matches('\n').count(),
            text,
            assertion,
        })
    }

    pub fn edit<'a>(&'a self, candidate: &'a Insertion) -> ConditionEdit<'a> {
        ConditionEdit {
            path: &self.file,
            digest: &self.digest,
            start: self.close,
            before: "}",
            after: &candidate.text,
        }
    }
}

struct FindTest<'a>(usize, Vec<&'a ItemFn>);
impl<'a> Visit<'a> for FindTest<'a> {
    fn visit_item_fn(&mut self, node: &'a ItemFn) {
        if node.sig.ident.span().start().line == self.0 {
            self.1.push(node);
        }
    }
}

pub(super) fn lines(source: &str, first: usize, last: usize) -> String {
    source
        .lines()
        .skip(first.saturating_sub(1))
        .take(last.saturating_sub(first) + 1)
        .collect::<Vec<_>>()
        .join("\n")
}

fn field_path(field: &str) -> bool {
    if field.len() > 128
        || !field
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.[]".contains(&b))
    {
        return false;
    }
    let Ok(expr) = syn::parse_str::<Expr>(&format!("case.{field}")) else {
        return false;
    };
    let mut part = &expr;
    loop {
        part = match part {
            Expr::Field(f) => &f.base,
            Expr::Index(i) if matches!(&*i.index, Expr::Lit(l) if matches!(l.lit,syn::Lit::Int(_))) => {
                &i.expr
            }
            Expr::Path(p) => return p.path.is_ident("case"),
            _ => return false,
        };
    }
}

fn assertion(call: &str, expected: &Value) -> Result<String, String> {
    Ok(match expected {
        Value::Bool(true) => format!("assert!({call});"),
        Value::Bool(false) => format!("assert!(!{call});"),
        Value::String(s) if matches!(s.as_str(), "ok" | "err") => {
            format!("assert!({call}.is_{s}());")
        }
        _ => format!("assert_eq!({call}, {});", literal(expected)?),
    })
}

fn literal(value: &Value) -> Result<String, String> {
    match value {
        Value::Bool(_) | Value::Number(_) => Ok(value.to_string()),
        Value::String(s) => Ok(format!("{s:?}")),
        Value::Array(a) if a.iter().all(Value::is_string) => {
            let strings = a
                .iter()
                .filter_map(Value::as_str)
                .map(|s| format!("{s:?}.into()"))
                .collect::<Vec<_>>();
            Ok(format!("vec![{}]", strings.join(", ")))
        }
        _ => Err("Expected a boolean, number, string or string vector.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_existing_calls_and_structured_arguments_can_be_replayed() {
        let test = "#[test]\nfn 审查() {\n    assert!(api::accept(2));\n}\n";
        let t = Template::parse(test, "src/lib.rs", 2).unwrap();
        let case =
            |name: &str, args: Value| json!({"call":name,"args":args,"expect":false}).to_string();
        let ok = t.candidate(&case("api::accept", json!([0]))).unwrap();
        assert_eq!(ok.assertion, 4);
        assert_eq!(ok.text, "    assert!(!api::accept(0));\n}");
        assert_eq!(&test[t.close..], "}\n");
        for bad in [
            case("api::accept", json!([])),
            case("std::process::exit", json!([0])),
            case("api::accept", json!([{"raw":"escape()"}])),
            "assert!(false);".to_owned(),
        ] {
            assert!(t.candidate(&bad).is_err(), "{bad}");
        }
        assert!(
            Template::parse(
                &test.replace("#[test]", "#[test] #[should_panic]"),
                "test.rs",
                2
            )
            .is_err()
        );
        assert!(
            Template::parse(
                &test.replace("审查()", "审查() -> Result<(), ()>"),
                "test.rs",
                2
            )
            .is_err()
        );
    }

    #[test]
    fn fixture_values_are_escaped_and_cannot_escape_the_test() {
        let source = "#[test] fn existing(){let c = sample(); assert!(c.validate().is_ok());}";
        let t = Template::parse(source, "lib.rs", 1).unwrap();
        let case = |field: &str, method: &str| {
            json!({"call":"sample","args":[],"expect":"err",
            "fixture":{"field":field,"value":["ok","t\u{0}\";\n} fn other() {"],"method":method}})
            .to_string()
        };
        let insert = t.candidate(&case("options[1].args", "validate")).unwrap();
        let changed = format!("{}{}", &source[..t.close], insert.text);
        assert_eq!(syn::parse_file(&changed).unwrap().items.len(), 1);
        assert_eq!(insert.assertion, 4);
        assert!(changed.contains("assert!(case.validate().is_err());"));
        assert!(changed.contains(r#"t\0\";\n}"#));
        for field in [
            "x();drop(case);x",
            "items[side_effect]",
            "bad\nfield",
            "a[1+2]",
            "a.",
        ] {
            assert!(t.candidate(&case(field, "validate")).is_err(), "{field}");
        }
        assert!(t.candidate(&case("items[0]", "delete")).is_err());
    }
}
