//! Data only. A confirmed interpretation is scoped to its own source and
//! entry. Natural language never grants permission by itself.
use super::*;
use syn::{BinOp, Expr, Lit};

#[derive(Debug, Serialize, PartialEq)]
pub(super) struct Example {
    args: Vec<Value>,
    expect: Value,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Rule {
    Examples(Vec<Example>),
    ExcludeZero,
    AtLeast(i64),
    AtMostUtf8Bytes(u64),
    OnlyIfTrue(usize),
    // Unknown requirements are still useful context for a reviewer.
    Hint,
}

impl Rule {
    pub fn matches(&self, args: &[Value]) -> Vec<Value> {
        let first = args.first();
        match self {
            Self::Examples(examples) => {
                return examples
                    .iter()
                    .filter(|e| e.args == args)
                    .map(|e| e.expect.clone())
                    .collect();
            }
            Self::AtLeast(min) => first
                .and_then(binding::integer)
                .map(|v| Value::Bool(v >= i128::from(*min))),
            Self::AtMostUtf8Bytes(max) => first
                .and_then(Value::as_str)
                .map(|v| Value::Bool(v.len() as u64 <= *max)),
            Self::OnlyIfTrue(i) => {
                (args.get(*i).and_then(Value::as_bool) == Some(false)).then_some(Value::Bool(false))
            }
            _ => None,
        }
        .into_iter()
        .collect()
    }
}

fn scalar(lit: &Lit) -> Option<Value> {
    match lit {
        Lit::Str(x) if x.suffix().is_empty() => Some(Value::String(x.value())),
        Lit::Bool(x) => Some(Value::Bool(x.value)),
        Lit::Int(x) if x.suffix().is_empty() => x.base10_parse::<u64>().ok().map(Value::from),
        _ => None,
    }
}

pub(super) fn literal(expr: &Expr) -> Option<Value> {
    match expr {
        Expr::Lit(e) if e.attrs.is_empty() => scalar(&e.lit),
        Expr::Unary(e) if matches!(e.op, syn::UnOp::Neg(_)) && e.attrs.is_empty() => {
            i64::try_from(-binding::integer(&literal(&e.expr)?)?)
                .ok()
                .map(Value::from)
        }
        _ => None,
    }
}

fn exact(line: &str, entry: &Entry) -> Option<Example> {
    let body = ["Acceptance:", "验收例：", "验收例:"]
        .iter()
        .find_map(|p| line.strip_prefix(p))?
        .trim();
    // Parse the complete line, never a matching substring in a counterexample.
    if body.len() > 4096
        || body.matches('(').count() != 1
        || body.contains("//")
        || body.contains("/*")
        || body.contains('#')
    {
        return None;
    }
    let Expr::Binary(eq) = syn::parse_str::<Expr>(body).ok()? else {
        return None;
    };
    let Expr::Call(call) = *eq.left else {
        return None;
    };
    let Expr::Path(path) = *call.func else {
        return None;
    };
    use quote::ToTokens;
    let name = path.to_token_stream().to_string().replace(' ', "");
    if !matches!(eq.op, BinOp::Eq(_)) || !entry.calls.contains(&name) {
        return None;
    }
    let args = call.args.iter().map(literal).collect::<Option<Vec<_>>>()?;
    let expect = literal(&eq.right)?;
    entry
        .accepts(&args, &expect)
        .then_some(Example { args, expect })
}

fn cells(line: &str) -> Option<Vec<&str>> {
    Some(
        line.trim()
            .strip_prefix('|')?
            .strip_suffix('|')?
            .split('|')
            .map(str::trim)
            .collect(),
    )
}

fn validate_header(header: &[&str], entry: &Entry) -> Option<()> {
    let (last, args) = header.split_last()?;
    if *last != "expect" || args.len() != entry.parameters.len() {
        return None;
    }
    for (cell, (name, _)) in args.iter().zip(&entry.parameters) {
        if *cell != name
            && !cell
                .strip_prefix(name)
                .is_some_and(|s| s.starts_with(" (") && s.ends_with(')'))
        {
            return None;
        }
    }
    Some(())
}

// Match parameter names in declared order. The entire header (including
// units) and all rows are displayed and confirmed as one immutable fact.
fn table(text: &str, entry: &Entry) -> Option<Vec<Example>> {
    let mut lines = text.lines();
    let header = cells(lines.next()?)?;
    validate_header(&header, entry)?;
    let sep = cells(lines.next()?)?;
    if sep.len() != header.len()
        || !sep
            .iter()
            .all(|s| s.len() >= 3 && s.bytes().all(|c| c == b'-'))
    {
        return None;
    }
    let mut examples = vec![];
    for row in lines {
        let mut values = cells(row)?
            .into_iter()
            .map(|v| serde_json::from_str(v).ok())
            .collect::<Option<Vec<Value>>>()?;
        let expect = values.pop()?;
        if !entry.accepts(&values, &expect) {
            return None;
        }
        examples.push(Example {
            args: values,
            expect,
        });
    }
    (!examples.is_empty()).then_some(examples)
}

fn has(text: &str, terms: &[&str]) -> bool {
    terms.iter().any(|s| text.contains(s))
}

fn numeric(text: &str) -> Option<i64> {
    const SMALL: [&str; 16] = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
        "eleven", "twelve", "thirteen", "fourteen", "fifteen",
    ];
    let mut numbers = text
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .filter_map(|n| {
            n.parse()
                .ok()
                .or_else(|| SMALL.iter().position(|w| *w == n).map(|x| x as i64))
        });
    let result = numbers.next()?;
    numbers.next().is_none().then_some(result)
}

fn inferred(text: &str, entry: &Entry) -> Option<Rule> {
    let s = text.to_lowercase();
    if entry.single().and_then(binding::range).is_some() {
        return numeric_rule(&s, entry);
    }
    output_rule(&s, entry)
}

fn numeric_rule(s: &str, entry: &Entry) -> Option<Rule> {
    if has(
        s,
        &[
            "nonzero",
            "non-zero",
            "zero is not a legal",
            "非零",
            "不能为零",
            "不得为零",
            "零的结果未",
            "零未定义",
        ],
    ) {
        return Some(Rule::ExcludeZero);
    }
    if entry.result == "Result" && has(s, &["zero returns err", "零返回 err", "零返回err"]) {
        return Some(Rule::Examples(vec![Example {
            args: vec![Value::from(0)],
            expect: Value::from("err"),
        }]));
    }
    if entry.result == "bool" && has(s, &["at least ", "至少", "不少于"]) {
        return numeric(s).map(Rule::AtLeast);
    }
    None
}

fn output_rule(s: &str, entry: &Entry) -> Option<Rule> {
    if entry.result == "bool"
        && entry.single() == Some("&str")
        && has(s, &["utf-8 byte", "utf-8 字节", "utf-8字节"])
        && has(s, &["up to and including", "at most", "不超过", "最多"])
    {
        return numeric(&s.replace("utf-8", ""))
            .and_then(|n| u64::try_from(n).ok())
            .map(Rule::AtMostUtf8Bytes);
    }
    if entry.result == "bool" && has(s, &["only if", "仅当"]) {
        let mut slots = entry.parameters.iter().enumerate().filter(|(_, (n, t))| {
            t == "bool"
                && s.split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|word| word == n)
        });
        let (slot, _) = slots.next()?;
        return slots.next().is_none().then_some(Rule::OnlyIfTrue(slot));
    }
    None
}

#[derive(Debug, Serialize)]
pub(super) struct Fact {
    pub source: String,
    pub source_sha256: String,
    pub line: usize,
    pub excerpt: String,
    pub rule: Rule,
    pub id: String,
    pub authority: Authority,
}

#[derive(Debug, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(super) enum Authority {
    Registered,
    Confirmed,
    Candidate,
    Hint,
}

impl Fact {
    pub fn trusted(&self) -> bool {
        matches!(self.authority, Authority::Registered | Authority::Confirmed)
    }
}

pub(super) struct Scanner<'a> {
    pub scope: &'a str,
    pub entry: Option<&'a Entry>,
    pub confirmed: &'a BTreeSet<String>,
    pub facts: Vec<Fact>,
}

fn next_block(lines: &[&str], first: usize) -> usize {
    let mut pos = first + 1;
    if lines[first].trim().starts_with('|') {
        while pos < lines.len() && lines[pos].trim().starts_with('|') {
            pos += 1;
        }
    }
    pos
}

impl Scanner<'_> {
    pub fn scan(&mut self, source: &str, text: &str, registered: bool) -> Result<(), String> {
        let digest = sha256(text.as_bytes());
        let lines = text.lines().collect::<Vec<_>>();
        let mut pos = 0;
        while pos < lines.len() {
            let first = pos;
            pos = next_block(&lines, first);
            let excerpt = lines[first..pos].join("\n");
            let excerpt = excerpt.trim();
            if excerpt.is_empty() {
                continue;
            }
            let (rule, mut authority) =
                self.classify(excerpt, registered && text.trim() == excerpt);
            if !registered && rule == Rule::Hint {
                continue;
            }
            if self.facts.len() >= 128 || excerpt.len() > 8192 {
                return Err(
                    "Too many or oversized contract excerpts. Narrow the registered scope.".into(),
                );
            }
            let key =
                serde_json::to_vec(&(self.scope, source, first, &digest, &rule)).map_err(err)?;
            let id = sha256(&key);
            if authority == Authority::Candidate && self.confirmed.contains(&id) {
                authority = Authority::Confirmed;
            }
            self.facts.push(Fact {
                source: source.into(),
                source_sha256: digest.clone(),
                line: first + 1,
                excerpt: excerpt.to_string(),
                rule,
                id,
                authority,
            });
        }
        Ok(())
    }

    fn classify(&self, text: &str, explicit: bool) -> (Rule, Authority) {
        let Some(entry) = self.entry else {
            return (Rule::Hint, Authority::Hint);
        };
        if let Some(example) = exact(text, entry) {
            let authority = if explicit {
                Authority::Registered
            } else {
                Authority::Candidate
            };
            return (Rule::Examples(vec![example]), authority);
        }
        if let Some(rows) = table(text, entry) {
            return (Rule::Examples(rows), Authority::Candidate);
        }
        if let Some(rule) = inferred(text, entry) {
            return (rule, Authority::Candidate);
        }
        (Rule::Hint, Authority::Hint)
    }
}
