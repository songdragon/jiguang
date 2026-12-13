//! Small, closed vocabularies. Every input span must belong to a production.
//! A phrase cannot start or end in the middle of an ASCII identifier.
use super::parse;

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn prefix<'a>(s: &'a str, phrase: &str) -> Option<&'a str> {
    let rest = s.strip_prefix(phrase)?;
    if phrase.ends_with(word) && rest.starts_with(word) {
        return None;
    }
    Some(rest)
}

fn quantity<T>(s: &str, number: fn(u64) -> T) -> Option<(T, &str)> {
    let width = if s.starts_with(word) {
        s.chars().take_while(|c| word(*c)).count()
    } else {
        s.chars().next()?.len_utf8()
    };
    let (n, rest) = s.split_at_checked(width)?;
    Some((number(parse::number(n)?), rest))
}

/// Longest complete match wins. Two different roles at the same span,
/// unknown words and oversized clauses all require abstention.
pub(super) fn read<T: Copy + Eq>(
    text: &str,
    terms: &[(&str, T)],
    names: &[(&str, T)],
    number: Option<fn(u64) -> T>,
) -> Option<Vec<T>> {
    // Rust identifiers may be spelled out as words, but only as a whole
    // phrase. A collision with a reserved word still makes the span ambiguous.
    let expanded: Vec<_> = names
        .iter()
        .filter(|(s, _)| s.contains('_'))
        .map(|(s, t)| (s.replace('_', " "), *t))
        .collect();
    let mut terms = terms.to_vec();
    terms.extend(expanded.iter().map(|(s, t)| (s.as_str(), *t)));
    let mut s = text.trim();
    let mut result = vec![];
    while !s.is_empty() {
        let (token, rest) = take(s, &terms, names).or_else(|| quantity(s, number?))?;
        result.push(token);
        if result.len() > 96 || rest.len() >= s.len() {
            return None;
        }
        s = rest.trim_start();
    }
    Some(result)
}

fn take<'a, T: Copy + Eq>(
    s: &'a str,
    terms: &[(&str, T)],
    names: &[(&str, T)],
) -> Option<(T, &'a str)> {
    let mut matches = terms
        .iter()
        .chain(names)
        .filter_map(|(phrase, t)| prefix(s, phrase).map(|rest| (*t, rest)));
    let (token, rest) = matches.clone().min_by_key(|(_, r)| r.len())?;
    (!matches.any(|(t, r)| r.len() == rest.len() && t != token)).then_some((token, rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terms_are_consumed_completely_and_unambiguously() {
        let terms = [("only", 1), ("only if", 2), ("为真", 3)];
        assert_eq!(
            read("only if a为真", &terms, &[("a", 4)], None),
            Some(vec![2, 4, 3])
        );
        for bad in [
            "only if abc",
            "only if a_b",
            "only if a?",
            "only if a unless",
        ] {
            assert!(read(bad, &terms, &[("a", 4)], None).is_none());
        }
        assert!(read("only", &terms, &[("only", 9)], None).is_none());
        assert!(read("only if", &terms, &[("only_if", 4)], None).is_none());
        assert_eq!(
            read("team lead", &terms, &[("team_lead", 4)], None),
            Some(vec![4])
        );
    }
}
