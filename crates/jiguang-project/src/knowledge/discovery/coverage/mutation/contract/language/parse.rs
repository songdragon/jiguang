//! Parse whole clauses. Every token outside the supported productions is a
//! reason to abstain, including footnotes, example framing and exceptions.
use super::*;

fn normalized(text: &str) -> String {
    let s = text.trim().to_ascii_lowercase();
    s.strip_suffix(['.', '。'])
        .unwrap_or(&s)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn background(text: &str) -> bool {
    matches!(
        normalized(text).as_str(),
        "check the registered behavior"
            | "check boundaries"
            | "check endpoints"
            | "boundary"
            | "boundary test"
            | "verify the requirement"
            | "regression test"
            | "测试边界"
            | "核对已登记行为"
            | "边界测试"
            | "回归测试"
    )
}

type Parsed = Result<Meaning, Vec<&'static str>>;

pub(super) fn meaning(text: &str, e: &Entry) -> Parsed {
    if text.len() > 2048 || e.parameters.len() > 3 {
        return Err(vec!["Outside bounded analysis."]);
    }
    let s = normalized(text);
    let rule = match (e.result.as_str(), e.parameters.len()) {
        ("bool", 1) if e.single() == Some("&str") => bytes(&s, e),
        ("bool", 1 | 3) => condition(&s, e),
        (_, 3) => adjustment(&s, e),
        (_, 2) => PartialRule::parse(&s, e).map(Meaning::RequiresReview),
        _ => None,
    };
    rule.or_else(|| extended(&s, e))
        .ok_or_else(|| vec![unresolved(&s, e)])
}

// A diagnostic identifies the next piece of evidence to inspect. It is
// neither a proposed answer nor a prompt to approve an unknown assumption.
fn unresolved(s: &str, e: &Entry) -> &'static str {
    if e.result == "bool" && e.parameters.iter().any(|(_, ty)| ty == "&str") {
        if !s.contains("utf-8") && !s.contains("utf8") {
            return "Cannot bind a UTF-8 byte measure. Check the encoding and unit before inferring a boundary.";
        }
        return "Incomplete byte rule. Check the measured parameter, transformations, total overhead, bound and return polarity.";
    }
    if e.result == "bool" && e.parameters.iter().all(|(_, ty)| ty == "bool") {
        return "Incomplete permission rule. Bind the action, prerequisites and exceptions. Eligibility alone need not guarantee approval.";
    }
    if e.parameters.len() == 3 && roles::signed(e) {
        return "Incomplete arithmetic rule. Bind the mode, signed operands and applicable branch. Do not infer an inverse operation.";
    }
    "No complete interpretation with unambiguous roles, units and scope."
}

fn extended(s: &str, e: &Entry) -> Option<Meaning> {
    if e.result == "bool"
        && e.parameters.len() <= 2
        && e.parameters.iter().any(|(_, t)| t == "&str")
    {
        return length::parse(s, e);
    }
    if e.result == "bool" {
        return permission::parse(s, e);
    }
    if e.parameters.len() == 3 {
        return change::parse(s, e);
    }
    None
}

pub(super) fn number(s: &str) -> Option<u64> {
    const WORDS: [&str; 21] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
        "twenty",
    ];
    const CN: [&str; 11] = [
        "零", "一", "二", "三", "四", "五", "六", "七", "八", "九", "十",
    ];
    if s.bytes().all(|c| c.is_ascii_digit()) {
        return s.parse().ok();
    }
    [WORDS.as_slice(), CN.as_slice()]
        .into_iter()
        .find_map(|list| list.iter().position(|w| *w == s))
        .map(|i| i as u64)
}

fn without_prefix<'a>(s: &'a str, choices: &[&str]) -> Option<&'a str> {
    choices.iter().find_map(|p| s.strip_prefix(p))
}

fn bound(s: &str) -> Option<(u64, bool)> {
    let upper = [
        "up to and including ",
        "at most ",
        "no more than ",
        "不超过",
        "至多",
        "最多",
    ];
    let strict = [
        "less than ",
        "fewer than ",
        "under ",
        "不足",
        "少于",
        "小于",
    ];
    if let Some(n) = without_prefix(s, &upper) {
        return Some((number(n.trim())?, true));
    }
    Some((number(without_prefix(s, &strict)?.trim())?, false))
}

fn bytes(s: &str, e: &Entry) -> Option<Meaning> {
    let arg = e.parameters[0].0.as_str();
    if !roles::accepts_text(e, arg) {
        return None;
    }
    let text = s
        .strip_suffix(". count encoded bytes, not characters")
        .unwrap_or(s);
    let (limit, inclusive, direction) =
        english_bytes(text, arg).or_else(|| chinese_bytes(text, arg))?;
    Some(length::upper_limit(limit, inclusive, direction))
}

fn english_bytes(s: &str, arg: &str) -> Option<(u64, bool, Direction)> {
    let rule = without_prefix(s, &["a ", "an ", "the "]).unwrap_or(s);
    if let Some(tail) = rule
        .strip_prefix(arg)
        .and_then(|t| t.strip_prefix(" is accepted "))
    {
        let tail = tail.strip_suffix(" utf-8 bytes")?;
        let (limit, inclusive) = bound(tail)?;
        return Some((limit, inclusive, Direction::Sufficient));
    }
    let tail = without_prefix(s, &["accept the ", "accept "])?.strip_prefix(arg)?;
    let (d, measure) = direction(tail)?;
    let limit = measure
        .strip_prefix("its utf-8 length is ")?
        .strip_suffix(" bytes")?;
    let (limit, inclusive) = bound(limit)?;
    Some((limit, inclusive, d))
}

fn chinese_bytes(s: &str, arg: &str) -> Option<(u64, bool, Direction)> {
    let noun = match arg {
        "label" => "标签",
        "name" => "名称",
        "message" => "消息",
        "title" => "标题",
        "token" => "令牌",
        "text" => "文本",
        "description" => "描述",
        _ => arg,
    };
    let tail = without_prefix(s, &[arg, noun])?.trim();
    let tail = without_prefix(
        tail,
        &[
            "的 utf-8 编码长度",
            "的utf-8编码长度",
            "的 utf-8 长度",
            "的utf-8长度",
        ],
    )
    .map(str::trim)
    .and_then(|s| s.strip_suffix("字节时接受"))
    .or_else(|| tail.strip_suffix("个 utf-8 字节即可接受"))
    .or_else(|| tail.strip_suffix("个utf-8字节即可接受"))?;
    let (n, inclusive) = bound(tail.trim())?;
    Some((n, inclusive, Direction::Sufficient))
}

fn direction(s: &str) -> Option<(Direction, &str)> {
    [
        (" only if ", Direction::Necessary),
        (" if and only if ", Direction::Both),
        (" if ", Direction::Sufficient),
        (" when ", Direction::Sufficient),
    ]
    .into_iter()
    .find_map(|(p, d)| s.strip_prefix(p).map(|tail| (d, tail)))
}

fn condition(s: &str, e: &Entry) -> Option<Meaning> {
    let flag = roles::boolean(e)?;
    let name = e.parameters[flag].0.as_str();
    if e.parameters.len() == 1 {
        return Some(Meaning::Condition {
            flag,
            stock: None,
            direction: single_condition(s, e, name)?,
        });
    }
    let (clause, domain) = s.split_once(". ")?;
    let stock = roles::slot(e, &["stock", "inventory", "available"])?;
    let requested = roles::slot(e, &["requested", "required", "demand", "quantity"])?;
    let ty = &e.parameters[stock].1;
    if !matches!(ty.as_str(), "u8" | "u16" | "u32" | "u64") || e.parameters[requested].1 != *ty {
        return None;
    }
    if domain != format!("all {ty} quantities, including zero, are supported") {
        return None;
    }
    let (action, tail) = clause.split_once(" is ")?;
    let (dir, terms) = direction(without_prefix(tail, &["permitted", "allowed"])?)?;
    if !dispatch_subject(action, e)
        || name != "signed"
        || terms != "the document is signed and the whole order is in stock"
    {
        return None;
    }
    Some(Meaning::Condition {
        flag,
        stock: Some((stock, requested)),
        direction: dir,
    })
}

fn dispatch_subject(action: &str, e: &Entry) -> bool {
    matches!(action, "dispatch" | "shipment" | "shipping" | "fulfillment")
        && (matches!(roles::leaf(e), "ready" | "is_ready") || positive_action(e, action))
}

// Keep identifier boundaries. A space between ASCII tokens cannot be
// discarded to manufacture an identifier when matching a Chinese clause.
fn compact_chinese(s: &str) -> Option<String> {
    if s.as_bytes()
        .windows(3)
        .any(|w| w[1] == b' ' && w[0].is_ascii_alphanumeric() && w[2].is_ascii_alphanumeric())
    {
        return None;
    }
    Some(s.replace(' ', ""))
}

fn single_condition(s: &str, e: &Entry, flag: &str) -> Option<Direction> {
    if let Some((action, tail)) = s.split_once(" is ") {
        let (dir, term) = direction(without_prefix(tail, &["permitted", "allowed", "enabled"])?)?;
        if term == flag || term == format!("{flag} is true") {
            return positive_action(e, action).then_some(dir);
        }
        return None;
    }
    let action = roles::leaf(e).strip_prefix("can_")?;
    if !positive_action(e, action) {
        return None;
    }
    let compact = compact_chinese(s)?;
    if compact == format!("只有{flag}为真才允许{action}")
        || compact == format!("{action}仅当{flag}为真时允许")
    {
        return Some(Direction::Necessary);
    }
    (compact == format!("只要{flag}为真就允许{action}")).then_some(Direction::Sufficient)
}

fn positive_action(e: &Entry, action: &str) -> bool {
    !action.is_empty()
        && action.chars().all(|c| c.is_ascii_alphabetic())
        && !["not", "denied", "disabled", "blocked", "unsigned"].contains(&action)
        && roles::leaf(e) == format!("can_{action}")
}

fn adjustment(s: &str, e: &Entry) -> Option<Meaning> {
    if !roles::signed(e) {
        return None;
    }
    let base = roles::base(e)?;
    let change = roles::slot(
        e,
        &[
            "adjustment",
            "delta",
            "offset",
            "change",
            "step",
            "increment",
        ],
    )?;
    let flag = roles::slot(e, &["reversed", "reverse", "undo", "debit"])?;
    if e.parameters[flag].1 != "bool"
        || e.parameters[base].1 == "bool"
        || e.parameters[change].1 == "bool"
    {
        return None;
    }
    let s = s.strip_suffix(". the result is signed").unwrap_or(s);
    let sub = branch(
        s,
        &e.parameters[base].0,
        &e.parameters[change].0,
        &e.parameters[flag].0,
    )?;
    Some(change::two_branches(base, change, flag, sub))
}

fn branch(s: &str, base: &str, delta: &str, flag: &str) -> Option<bool> {
    for (first, second, from, to, sub) in [
        ("subtract", "add", "from", "to", true),
        ("add", "subtract", "to", "from", false),
    ] {
        if s == format!("{first} the {delta} when {flag}, otherwise {second} it")
            || s == format!(
                "when {flag}, {first} {delta} {from} {base}, otherwise {second} {delta} {to} {base}"
            )
        {
            return Some(sub);
        }
    }
    let s = compact_chinese(s)?.replace(',', "，");
    if s == format!("{flag}为真时从{base}减去{delta}，否则加上{delta}")
        || s == format!("如果{flag}，则{base}减去{delta}，否则加上{delta}")
    {
        return Some(true);
    }
    None
}
