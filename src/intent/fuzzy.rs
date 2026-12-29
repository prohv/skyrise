//! A single insertion, deletion, substitution or adjacent transposition.
//! Never guess short abbreviations, IDs or non-ASCII text.
pub(super) fn near(a: &str, b: &str) -> bool {
    if a.len().min(b.len()) < 4
        || a.len().abs_diff(b.len()) > 1
        || !a.bytes().chain(b.bytes()).all(|c| c.is_ascii_alphabetic())
    {
        return false;
    }
    let (a, b) = if a.len() >= b.len() {
        (a.as_bytes(), b.as_bytes())
    } else {
        (b.as_bytes(), a.as_bytes())
    };
    let i = a.iter().zip(b).position(|(x, y)| x != y).unwrap_or(b.len());
    if a.len() != b.len() {
        return a[i + 1..] == b[i..];
    }
    i < b.len()
        && (a[i + 1..] == b[i + 1..]
            || (i + 1 < b.len()
                && a[i] == b[i + 1]
                && a[i + 1] == b[i]
                && a[i + 2..] == b[i + 2..]))
}

pub(super) fn one_word_off(input: &str, label: &str) -> bool {
    let mut words = input.split_whitespace();
    let mut changed = false;
    for expected in label.split_whitespace() {
        let Some(actual) = words.next() else {
            return false;
        };
        if actual != expected {
            if changed || !near(actual, expected) {
                return false;
            }
            changed = true;
        }
    }
    changed && words.next().is_none()
}
