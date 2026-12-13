//! A byte comparator has an explicit polarity, measure, bound and
//! implication direction. A payload and its framing occupy separate bytes.
use super::*;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Op {
    Below,
    AtMost,
    Exactly,
    AtLeast,
    Above,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Limit {
    Constant(u64),
    Parameter(usize),
}

#[derive(Debug, Serialize)]
pub(super) struct Length {
    text: usize,
    extra: u64,
    op: Op,
    limit: Limit,
    direction: Direction,
}

pub(super) fn upper_limit(limit: u64, inclusive: bool, direction: Direction) -> Meaning {
    Meaning::Length(Length {
        text: 0,
        extra: 0,
        op: if inclusive { Op::AtMost } else { Op::Below },
        limit: Limit::Constant(limit),
        direction,
    })
}

impl Length {
    pub(super) fn evaluate(&self, args: &[Value]) -> Option<(Value, String)> {
        let size = u64::try_from(args.get(self.text)?.as_str()?.len()).ok()?;
        let total = size.checked_add(self.extra)?;
        let bound = match self.limit {
            Limit::Constant(n) => n,
            Limit::Parameter(i) => args.get(i)?.as_u64()?,
        };
        let matches = match self.op {
            Op::Below => total < bound,
            Op::AtMost => total <= bound,
            Op::Exactly => total == bound,
            Op::AtLeast => total >= bound,
            Op::Above => total > bound,
        };
        Some((
            self.direction.consequence(matches)?,
            format!(
                "UTF-8 payload {size} + {} framing bytes = {total}, {:?} {bound} is {matches}",
                self.extra, self.op
            ),
        ))
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Part {
    Text,
    Utf8,
    Byte,
    Size,
    Is,
    Accept,
    Spill,
    Iff,
    If,
    Only,
    Negative,
    ShorterFail,
    LongerFail,
    Cut(Op),
    Bound(Limit),
    Sep,
    End,
    Frame,
    Reserve,
    Unit,
    Full,
    Raw,
    Total,
}
use Part::*;

fn amount(n: u64) -> Part {
    Bound(Limit::Constant(n))
}

#[rustfmt::skip]
const WORDS: &[(&str, Part)] = &[
    ("utf-8", Utf8), ("utf8", Utf8), ("utf-8 encoded", Utf8),
    ("utf-8 encoding", Utf8), ("encoded in utf-8", Utf8), ("按 utf-8 计", Utf8),
    ("以 utf-8 编码", Utf8), ("byte", Byte), ("bytes", Byte),
    ("字节", Byte), ("个字节", Byte), ("-byte", Byte),
    ("length", Size), ("length gate", Size), ("size", Size),
    ("encoded length", Size), ("长度", Size), ("编码长度", Size),
    ("字节数", Size), ("的长度", Size), ("raw", Raw),
    ("原始", Raw), ("原串的", Raw), ("原样", Raw),
    ("is", Is), ("is exactly", Cut(Op::Exactly)), ("occupies", Is),
    ("takes", Is), ("为", Is), ("at most", Cut(Op::AtMost)),
    ("no more than", Cut(Op::AtMost)), ("within", Cut(Op::AtMost)), ("不超过", Cut(Op::AtMost)),
    ("最多", Cut(Op::AtMost)), ("至多", Cut(Op::AtMost)), ("at least", Cut(Op::AtLeast)),
    ("no fewer than", Cut(Op::AtLeast)), ("至少", Cut(Op::AtLeast)), ("至少要有", Cut(Op::AtLeast)),
    ("不少于", Cut(Op::AtLeast)), ("达到", Cut(Op::AtLeast)), ("exactly", Cut(Op::Exactly)),
    ("恰好", Cut(Op::Exactly)), ("正好", Cut(Op::Exactly)), ("等于", Cut(Op::Exactly)),
    ("恰为", Cut(Op::Exactly)), ("less than", Cut(Op::Below)), ("fewer than", Cut(Op::Below)),
    ("shorter than", Cut(Op::Below)), ("少于", Cut(Op::Below)), ("小于", Cut(Op::Below)),
    ("不足", Cut(Op::Below)), ("exceeds", Cut(Op::Above)), ("exceed", Cut(Op::Above)),
    ("more than", Cut(Op::Above)), ("longer than", Cut(Op::Above)), ("超过", Cut(Op::Above)),
    ("大于", Cut(Op::Above)), ("if and only if", Iff), ("exactly when", Iff),
    ("precisely when", Iff), ("iff", Iff), ("当且仅当", Iff),
    ("only if", Only), ("仅当", Only), ("if", If),
    ("when", If), ("当", If), ("pass", Accept),
    ("passes", Accept), ("is accepted", Accept), ("accept", Accept),
    ("accepts", Accept), ("is valid", Accept),
    ("通过", Accept), ("接受", Accept), ("合格", Accept),
    ("有效", Accept),
    ("otherwise reject", Negative), ("otherwise fail", Negative), ("reject all shorter ones", ShorterFail),
    ("reject all longer ones", LongerFail), ("utf-8 payload of", Utf8),
    ("of", Unit), ("original", Raw), ("total", Total), ("总计", Total),
    ("terminator", Frame), ("header", Frame), ("delimiter", Frame),
    ("mark as clipped", Spill), ("clip", Spill),
    ("正好是", Cut(Op::Exactly)), ("结束字节", Frame), ("终止字节", Frame),
    ("字节的", Byte), ("超出则失败", LongerFail), ("超出则拒绝", LongerFail),
    ("不足则拒绝", ShorterFail), ("as raw utf-8", Utf8),
    ("否则拒绝", Negative), ("否则失败", Negative), ("否则不通过", Negative),
    ("spill", Spill), ("overflow", Spill), ("truncate", Spill),
    ("溢出", Spill), ("需要溢出存储", Spill), ("裁剪", Spill),
    ("the", Unit), ("a", Unit), ("an", Unit),
    ("its", Unit), ("it", Unit), ("long", Full),
    ("的", Unit), ("时", If), ("即", If),
    ("则", If), ("reserve", Reserve), ("预留", Reserve),
    ("for the terminator", Frame), ("for a terminator", Frame), ("for the header", Frame),
    (",", Sep), ("，", Sep),
    ("。", End), (".", End), ("；", End),
    (";", End),
];

fn positive(e: &Entry, arg: &str) -> bool {
    let name = roles::leaf(e);
    roles::accepts_text(e, arg)
        || ["can_store", "can_fit"]
            .iter()
            .any(|p| name == *p || name == format!("{p}_{arg}"))
        || ["ok", "fits", "valid", "accepted", "allowed"]
            .iter()
            .any(|s| name == format!("{arg}_{s}"))
}

fn spill(name: &str) -> bool {
    [
        "needs_spill",
        "is_clipped",
        "needs_truncation",
        "is_truncated",
        "overflows",
        "too_long",
        "is_too_long",
        "exceeds_limit",
    ]
    .contains(&name)
}

fn operands(e: &Entry) -> Option<(usize, Option<usize>)> {
    let mut vars = e.parameters.iter().enumerate();
    let text = vars.find(|(_, (_, t))| t == "&str")?.0;
    let limit = e.parameters.iter().enumerate().find(|(i, _)| *i != text);
    match limit {
        Some((i, (_, ty))) if matches!(ty.as_str(), "u8" | "u16" | "u32" | "u64") => {
            Some((text, Some(i)))
        }
        None => Some((text, None)),
        _ => None,
    }
}

fn comparator(parts: &[Part]) -> Option<(Op, Limit)> {
    let parts = parts.strip_prefix(&[Total]).unwrap_or(parts);
    let parts = parts.strip_prefix(&[Is]).unwrap_or(parts);
    match parts {
        [Cut(op), Bound(n), Byte]
        | [Cut(op), Bound(n), Utf8, Byte]
        | [Cut(op), Bound(n), Byte, Utf8]
        | [Cut(op), Bound(n), Byte, Full] => Some((*op, *n)),
        _ => None,
    }
}

fn assertion(tokens: &[Part]) -> Option<(Op, Limit, Direction)> {
    let (direction, rest) = match tokens {
        [Iff, rest @ ..] => (Direction::Both, rest),
        [Only, rest @ ..] => (Direction::Necessary, rest),
        [If, rest @ ..] => (Direction::Sufficient, rest),
        rest => (Direction::Sufficient, rest),
    };
    let rest = rest.strip_prefix(&[Utf8, Size]).unwrap_or(rest);
    let (op, n) = comparator(rest)?;
    Some((op, n, direction))
}

fn subject(tokens: &[Part]) -> Option<&[Part]> {
    match tokens {
        [Text, Utf8, rest @ ..] | [Utf8, Text, rest @ ..] | [Text, rest @ ..] => Some(rest),
        _ => None,
    }
}

fn rule_tail(rest: &[Part]) -> Option<(Op, Limit, Direction)> {
    match rest {
        [Accept, Utf8, Size, Iff, rest @ ..] => {
            let (op, n) = comparator(rest)?;
            Some((op, n, Direction::Both))
        }
        [prefix @ .., If, Accept, Sep | End, Negative] => {
            let (op, n) = comparator(prefix)?;
            Some((op, n, Direction::Both))
        }
        [prefix @ .., If, Accept] => {
            let (op, n) = comparator(prefix)?;
            Some((op, n, Direction::Sufficient))
        }
        [Accept, rest @ .., End, otherwise] => {
            let (op, n) = comparator(rest)?;
            let complete = matches!(
                (op, otherwise),
                (_, Negative) | (Op::AtLeast, ShorterFail) | (Op::AtMost, LongerFail)
            );
            complete.then_some((op, n, Direction::Both))
        }
        [Accept, tail @ ..] => assertion(tail),
        _ => None,
    }
}

fn relation(tokens: &[Part]) -> Option<(Op, Limit, Direction)> {
    match tokens {
        [Accept, Text, rest @ ..] => assertion(rest),
        _ => {
            let rest = subject(tokens)?;
            rule_tail(rest.strip_prefix(&[Size]).unwrap_or(rest))
        }
    }
}

fn framing(tokens: &[Part], overflow: bool) -> Option<(Op, Limit, Direction, u64)> {
    match tokens {
        [
            Reserve,
            Bound(Limit::Constant(k)),
            Byte,
            Frame,
            End,
            rest @ ..,
        ] if rest.contains(&Total) => predicate(rest, overflow, *k),
        _ => predicate(tokens, overflow, 0),
    }
}
fn predicate(tokens: &[Part], overflow: bool, extra: u64) -> Option<(Op, Limit, Direction, u64)> {
    if overflow {
        let [Spill, Iff, rest @ ..] = tokens else {
            return None;
        };
        let (op, n) = comparator(subject(rest)?)?;
        return Some((op, n, Direction::Both, extra));
    }
    let (op, n, d) = relation(tokens)?;
    Some((op, n, d, extra))
}

// Bind modifiers only to identifiers from this very signature. A noun
// qualifier never decides whether a result means success or failure.
fn vocabulary(e: &Entry, text: usize, limit: Option<usize>) -> Vec<(&str, Part)> {
    let arg = e.parameters[text].0.as_str();
    let mut names = vec![(arg, Text)];
    if let Some(i) = limit {
        names.push((&e.parameters[i].0, Bound(Limit::Parameter(i))))
    }
    names
}

pub(super) fn parse(s: &str, e: &Entry) -> Option<Meaning> {
    let (text, limit) = operands(e)?;
    let name = roles::leaf(e);
    let arg = &e.parameters[text].0;
    let mut names = vocabulary(e, text, limit);
    // Require the complete, contiguous noun in the clause. A name like
    // widget_ok(code) cannot license a rule about an unqualified code.
    let qualified;
    let overflow = spill(name);
    if !overflow && !positive(e, arg) {
        let subject = name.strip_suffix("_ok")?;
        if subject.is_empty() || !subject.chars().all(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        qualified = format!("{subject}_{arg}");
        names[0] = (&qualified, Text);
    }
    let parts = lex::read(s, WORDS, &names, Some(amount))?;
    let grammar = parts
        .iter()
        .copied()
        .filter(|p| !matches!(p, Unit | Raw))
        .collect::<Vec<_>>();
    let (op, bound, direction, extra) = framing(&grammar, overflow)?;
    if !grammar.contains(&Utf8) || matches!(bound, Limit::Constant(_)) != limit.is_none() {
        return None;
    }
    Some(Meaning::Length(Length {
        text,
        extra,
        op,
        limit: bound,
        direction,
    }))
}
