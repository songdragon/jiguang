//! Closed Boolean implications, not a majority vote. An incomplete rule
//! may force denial, or force success, or leave this particular call open.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct Literal {
    index: usize,
    positive: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct Permission {
    terms: Vec<Literal>,
    any: bool,
    direction: Direction,
    outcome: bool,
}

impl Permission {
    pub(super) fn evaluate(&self, args: &[Value]) -> Option<(Value, String)> {
        let mut satisfied = !self.any;
        for term in &self.terms {
            if (args.get(term.index)?.as_bool()? == term.positive) == self.any {
                satisfied = self.any;
                break;
            }
        }
        let result = self.direction.consequence(satisfied)?.as_bool()? == self.outcome;
        let operator = if self.any { "any" } else { "all" };
        Some((
            Value::Bool(result),
            format!(
                "{operator} predicate = {satisfied}, {:?} for outcome {}",
                self.direction, self.outcome
            ),
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Arg(usize),
    Action,
    And,
    Or,
    Not,
    Yes,
    No,
    Permit,
    Deny,
    Only,
    If,
    Iff,
    Required,
    Prerequisite,
    Enough,
    Never,
    Then,
    End,
    Open,
    Actor,
}
use Part::*;

#[rustfmt::skip]
const WORDS:&[(&str,Part)] = &[
    ("and",And),("并且",And),("且",And),("与",And),("同时",And),("和",And),
    ("or",Or),("或",Or),("或者",Or),("not",Not),("未",Not),("没有",Not),
    ("不",Not),("未被",Not),("no",Not),("is not",Not),("has no",Not),
    ("is true",Yes),("is set",Yes),("为真",Yes),("is false",No),("为假",No),
    ("is permitted",Permit),("is allowed",Permit),("is granted",Permit),("is guaranteed",Permit),
    ("允许",Permit),("许可",Permit),("可",Permit),("即可",Permit),("就能",Permit),
    ("is denied",Deny),("is forbidden",Deny),("is blocked",Deny),("不能",Deny),("禁止",Deny),("不允许",Deny),
    ("only if",Only),("only when",Only),("requires",Only),("仅当",Only),("要求",Only),
    ("只有",Only),("方可",Prerequisite),("才允许",Prerequisite),("才可",Prerequisite),("if",If),("when",If),
    ("只要",If),("如果",If),("若",If),("当",If),
    ("iff",Iff),("if and only if",Iff),("exactly when",Iff),("当且仅当",Iff),
    ("同时满足，且仅在此时",Iff),("is required for",Required),("is necessary for",Required),
    ("are required for",Required),("是必要条件",Required),("is sufficient for",Enough),
    ("guarantees",Enough),("guarantee",Enough),("足以",Enough),
    ("就不能",Never),("then",Then),("则",Then),("时",Then),(",",Then),("，",Then),
    (".",End),("。",End),(";",End),("；",End),
    ("user",Actor),("the user",Actor),("用户",Actor),("申请人",Actor),
    ("获准",Permit),("均可",Permit),("其他情况另行审核",Open),
    ("其余情况另行决定",Open),("其他情形另行处理",Open),
    ("other cases are reviewed individually",Open),("otherwise subject to review",Open),
    ("其他情况另行审批",Open),("其余情况另行审批",Open),("其余情况由人工决定",Open),
];

/// Only exact references, explicit polarity, or a small unambiguous
/// translation. No 'flag' guessing and no assignment by parameter order.
fn vocabulary(e: &Entry) -> Option<Vec<(&str, Part)>> {
    let name = roles::leaf(e);
    let action = ["can_", "may_", "allow_", "permit_"]
        .iter()
        .find_map(|p| name.strip_prefix(p))?;
    if ["not", "denied", "disabled", "blocked", "unsigned"].contains(&action)
        || action.starts_with("not_")
        || action.is_empty()
        || !action.chars().all(|c| c.is_ascii_alphabetic() || c == '_')
    {
        return None;
    }
    let mut names = vec![(action, Action), (name, Action)];
    for (i, (param, ty)) in e.parameters.iter().enumerate() {
        if ty != "bool"
            || ["flag", "state", "blocked", "unsigned", "unknown"].contains(&param.as_str())
        {
            return None;
        }
        names.push((param, Arg(i)));
    }
    Some(names)
}

fn literal(parts: &[Part]) -> Option<Literal> {
    let (index, positive) = match parts {
        [Arg(i)] | [Arg(i), Yes] => (*i, true),
        [Not, Arg(i)] | [Arg(i), No] => (*i, false),
        _ => return None,
    };
    Some(Literal { index, positive })
}

fn predicate(parts: &[Part]) -> Option<(Vec<Literal>, bool)> {
    let any = parts.contains(&Or);
    if any && parts.contains(&And) {
        return None;
    }
    let items = parts
        .split(|x| matches!(x, And | Or))
        .map(literal)
        .collect::<Option<Vec<_>>>()?;
    let mut seen = BTreeSet::new();
    items
        .iter()
        .all(|t| seen.insert(t.index))
        .then_some((items, any))
}

fn implication(parts: &[Part]) -> Option<(Direction, bool, &[Part])> {
    match parts {
        [Action, Permit, Only, rest @ ..]
        | [Action, Only, rest @ ..]
        | [rest @ .., Prerequisite, Action] => Some((Direction::Necessary, true, rest)),
        [Action, Permit, Iff, rest @ ..]
        | [rest @ .., Iff, Then, Permit, Action]
        | [rest @ .., Iff, Then, Actor, Permit, Action] => Some((Direction::Both, true, rest)),
        [Action, Permit, If, rest @ ..]
        | [rest @ .., Enough, Action]
        | [rest @ .., Then, Permit, Action] => Some((Direction::Sufficient, true, rest)),
        [Action, Deny, If, rest @ ..]
        | [rest @ .., Never, Action]
        | [rest @ .., Then, Deny, Action] => Some((Direction::Sufficient, false, rest)),
        [rest @ .., Required, Action] => Some((Direction::Necessary, true, rest)),
        _ => None,
    }
}

pub(super) fn parse(s: &str, e: &Entry) -> Option<Meaning> {
    let names = vocabulary(e)?;
    let parts = lex::read(s, WORDS, &names, None)?;
    let parts = parts.strip_suffix(&[End, Open]).unwrap_or(&parts);
    let (direction, outcome, conditions) = match parts {
        [Only, rest @ .., Prerequisite, Action] => (Direction::Necessary, true, rest),
        [If, rest @ .., Permit, Action] => (Direction::Sufficient, true, rest),
        [If, rest @ .., Deny, Action] => (Direction::Sufficient, false, rest),
        _ => implication(parts)?,
    };
    let (terms, any) = predicate(conditions.strip_suffix(&[Then]).unwrap_or(conditions))?;
    Some(Meaning::Permission(Permission {
        terms,
        any,
        direction,
        outcome,
    }))
}
