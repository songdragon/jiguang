//! Compile one or two signed update clauses. Never infer an unmentioned
//! inverse branch from the implementation or from the other branch.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Sign {
    Add,
    Subtract,
}

#[derive(Debug, Serialize)]
pub(super) struct Change {
    base: usize,
    quantity: usize,
    flag: usize,
    on: Option<Sign>,
    off: Option<Sign>,
}

pub(super) fn two_branches(
    base: usize,
    quantity: usize,
    flag: usize,
    subtract_when_true: bool,
) -> Meaning {
    let (on, off) = if subtract_when_true {
        (Sign::Subtract, Sign::Add)
    } else {
        (Sign::Add, Sign::Subtract)
    };
    Meaning::Change(Change {
        base,
        quantity,
        flag,
        on: Some(on),
        off: Some(off),
    })
}

impl Change {
    pub(super) fn evaluate(&self, args: &[Value], out: &str) -> Option<(Value, String)> {
        let enabled = args.get(self.flag)?.as_bool()?;
        let sign = if enabled { self.on? } else { self.off? };
        let base = binding::integer(args.get(self.base)?)?;
        let quantity = binding::integer(args.get(self.quantity)?)?;
        let (op, total) = match sign {
            Sign::Add => ("+", base.checked_add(quantity)?),
            Sign::Subtract => ("-", base.checked_sub(quantity)?),
        };
        let value = Value::from(i64::try_from(total).ok()?);
        binding::fits(out, &value).then(|| {
            (
                value,
                format!(
                    "args[{}]={enabled}, {base} {op} {quantity} = {total} ({out})",
                    self.flag
                ),
            )
        })
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Part {
    Operand(usize),
    Flag,
    On,
    Off,
    When,
    Otherwise,
    Then,
    Output,
    Plus,
    Minus,
    From,
    To,
    Opposite,
    Unspecified,
    Separator,
    Article,
    Signed,
    Pair,
    Sum,
    Context,
    Policy,
}
use Part::*;

#[rustfmt::skip]
const TERMS:&[(&str,Part)]=&[
    ("add",Plus),("adds",Plus),("increase by",Plus),("plus",Plus),("+",Plus),
    ("subtract",Minus),("subtracts",Minus),("deduct",Minus),("deducts",Minus),("minus",Minus),("-",Minus),
    ("减去",Minus),("扣去",Minus),("扣除",Minus),("减",Minus),("加上",Plus),("加",Plus),("增加",Plus),
    ("when",When),("if",When),("for",When),("at",When),("in",When),("若",When),("当",When),("如果",When),
    ("on",On),("is true",On),("为真",On),("开启",On),("启用",On),("打开",On),
    ("off",Off),("is false",Off),("为假",Off),("关闭",Off),("禁用",Off),("not",Off),("非",Off),
    ("otherwise",Otherwise),("else",Otherwise),("否则",Otherwise),("其他情况",Otherwise),
    ("outside",Opposite),("without",Opposite),
    ("时",Then),("时为",Then),("下",Then),("means",Then),("then",Then),("=",Then),("则",Then),
    ("return",Output),("returns",Output),("result is",Output),("set the result to",Output),
    ("返回",Output),("结果为",Output),("取",Output),("等于",Output),
    ("from",From),("从",From),("to",To),("到",To),("the",Article),("that same",Article),
    ("在",When),("将",Article),("把",Article),("该",Article),("直接",Article),("与",Pair),("相加",Sum),
    ("current",Context),("initial",Context),
    ("the current",Context),("starting",Context),("original",Context),
    ("rule",Policy),("calculation",Policy),("result",Policy),
    ("depends on configuration",Unspecified),
    ("is configured separately",Unspecified),("belongs to a separate contract",Unspecified),
    ("is not specified",Unspecified),("is outside this contract",Unspecified),("-on",On),("-off",Off),
    ("有符号",Signed),("signed",Signed),("the signed",Signed),
    ("unspecified",Unspecified),("is unspecified",Unspecified),("is undefined",Unspecified),
    ("use the configured policy",Unspecified),("未定义",Unspecified),("另行规定",Unspecified),
    ("。",Separator),(".",Separator),(";",Separator),("；",Separator),(",",Separator),("，",Separator),
];

fn variables(e: &Entry, flag: usize) -> Vec<(&str, Part)> {
    let mut names = vec![];
    for (i, (name, _)) in e.parameters.iter().enumerate() {
        let part = if flag == i { Flag } else { Operand(i) };
        names.push((name.as_str(), part));
    }
    names
}

fn condition(parts: &[Part]) -> Option<(bool, &[Part])> {
    let parts = parts.strip_prefix(&[When]).unwrap_or(parts);
    let (on, expr) = match parts {
        [Flag, Off, rest @ ..] | [Off | Opposite, Flag, rest @ ..] => (false, rest),
        [Flag, On, rest @ ..] | [Flag, rest @ ..] => (true, rest),
        _ => return None,
    };
    let expr = expr.strip_prefix(&[Separator]).unwrap_or(expr);
    Some((on, expr.strip_prefix(&[Then]).unwrap_or(expr)))
}

fn operation(parts: &[Part]) -> Option<(usize, usize, Sign)> {
    let parts = parts.strip_prefix(&[Output]).unwrap_or(parts);
    let (x, y, sign) = match parts {
        [Operand(y), Pair, Operand(x), Sum] => (*x, *y, Sign::Add),
        [Operand(x), Plus, Operand(y)] | [Plus, Operand(y), To, Operand(x)] => (*x, *y, Sign::Add),
        [Operand(x), Minus, Operand(y)]
        | [Minus, Operand(y), From, Operand(x)]
        | [From, Operand(x), Minus, Operand(y)] => (*x, *y, Sign::Subtract),
        _ => return None,
    };
    (x != y).then_some((x, y, sign))
}

fn second_clause(rest: &[Part], first: bool, x: usize, y: usize) -> Option<Option<Sign>> {
    if rest.is_empty() {
        return Some(None);
    }
    let expr = match rest {
        [Otherwise, r @ ..] => r.strip_prefix(&[Then]).unwrap_or(r),
        [Off, Then, r @ ..] if first => r,
        [On, Then, r @ ..] if !first => r,
        _ => {
            let (on, r) = condition(rest)?;
            if first == on {
                return None;
            }
            r
        }
    };
    if matches!(expr, [Unspecified] | [Policy, Unspecified]) {
        return Some(None);
    }
    let (a, b, sign) = operation(expr)?;
    (a == x && b == y).then_some(Some(sign))
}

pub(super) fn parse(s: &str, e: &Entry) -> Option<Meaning> {
    if !roles::signed(e) {
        return None;
    }
    let flag = e.parameters.iter().position(|(_, ty)| ty == "bool")?;
    if e.parameters.iter().filter(|(_, ty)| ty == "bool").count() != 1 {
        return None;
    }
    let words = lex::read(s, TERMS, &variables(e, flag), None)?;
    // Context words can qualify operands, never the direction or an exception.
    if words.iter().enumerate().any(|(i, token)| {
        matches!(token, Context | Signed) && !matches!(words.get(i + 1), Some(Operand(_)))
    }) {
        return None;
    }
    let tokens = words
        .into_iter()
        .filter(|t| !matches!(t, Article | Signed | Context))
        .collect::<Vec<_>>();
    let (enabled, rest) = condition(&tokens)?;
    let mut parts = rest.splitn(2, |t| *t == Separator);
    let (base, quantity, sign) = operation(parts.next()?)?;
    let other = second_clause(parts.next().unwrap_or_default(), enabled, base, quantity)?;
    let (on, off) = if enabled {
        (Some(sign), other)
    } else {
        (other, Some(sign))
    };
    Some(Meaning::Change(Change {
        flag,
        base,
        quantity,
        on,
        off,
    }))
}
