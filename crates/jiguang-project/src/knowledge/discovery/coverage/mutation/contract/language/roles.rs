//! Closed role vocabularies. Substrings and fuzzy matches never decide polarity.
use super::*;

pub(super) fn leaf(entry: &Entry) -> &str {
    entry.symbol.rsplit("::").next().unwrap_or_default()
}

pub(super) fn accepts_text(entry: &Entry, noun: &str) -> bool {
    let name = leaf(entry);
    [
        "fits",
        "valid",
        "is_valid",
        "accept",
        "accepts",
        "allowed",
        "is_allowed",
    ]
    .iter()
    .any(|p| name == *p || name == format!("{p}_{noun}"))
}

pub(super) fn slot(entry: &Entry, words: &[&str]) -> Option<usize> {
    let mut slots = entry
        .parameters
        .iter()
        .enumerate()
        .filter(|(_, (name, _))| words.contains(&name.as_str()));
    let (i, _) = slots.next()?;
    slots.next().is_none().then_some(i)
}

pub(super) fn boolean(entry: &Entry) -> Option<usize> {
    let mut slots = entry
        .parameters
        .iter()
        .enumerate()
        .filter(|(_, (_, ty))| ty == "bool");
    let (idx, (name, _)) = slots.next()?;
    let unambiguous = [
        "signed",
        "verified",
        "approved",
        "confirmed",
        "enabled",
        "paid",
        "active",
        "authorized",
        "authenticated",
        "registered",
        "available",
        "consented",
        "validated",
        "checked",
        "licensed",
    ];
    (slots.next().is_none() && unambiguous.contains(&name.as_str())).then_some(idx)
}

pub(super) fn signed(entry: &Entry) -> bool {
    fn signed_type(ty: &str) -> bool {
        matches!(ty, "i8" | "i16" | "i32" | "i64")
    }
    signed_type(&entry.result)
        && entry
            .parameters
            .iter()
            .all(|(_, ty)| ty == "bool" || signed_type(ty))
}

pub(super) fn base(entry: &Entry) -> Option<usize> {
    let i = slot(
        entry,
        &[
            "balance",
            "base",
            "total",
            "amount",
            "value",
            "count",
            "quantity",
            "initial",
            "starting_balance",
            "score",
            "position",
            "level",
            "principal",
            "distance",
            "stock",
        ],
    )?;
    let base = &entry.parameters[i].0;
    let name = leaf(entry);
    let positive = [
        "net",
        "adjust",
        "adjusted",
        "apply",
        "update",
        "compute",
        "calculate",
        "result",
        "final",
        "apply_adjustment",
        "apply_delta",
    ];
    positive
        .iter()
        .any(|p| name == *p || name == format!("{p}_{base}"))
        .then_some(i)
}
