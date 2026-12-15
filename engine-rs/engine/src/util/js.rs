//! JavaScript built-ins whose results the engine depends on.
use std::cmp::Ordering;

/// Primary weight of a character in ICU's root collation, which
/// `String.prototype.localeCompare` uses: whitespace, then punctuation and
/// symbols, then digits, then letters without regard to case. Covers ASCII,
/// which is all the planet names use; other characters sort after letters by
/// code point.
fn primary(c: char) -> (u32, u32) {
    const PUNCTUATION: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    if c.is_whitespace() {
        return (0, c as u32);
    }
    if let Some(i) = PUNCTUATION.find(c) {
        return (1, i as u32);
    }
    if c.is_ascii_digit() {
        return (2, c as u32);
    }
    if c.is_ascii_alphabetic() {
        return (3, c.to_ascii_lowercase() as u32);
    }
    (4, c as u32)
}

/// `a.localeCompare(b)` in the default locale, for ASCII strings: letters
/// compare case-insensitively first, then lowercase sorts before uppercase.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    let pa = a.chars().map(primary);
    let pb = b.chars().map(primary);
    match pa.cmp(pb) {
        Ordering::Equal => {}
        other => return other,
    }
    // Tertiary: lowercase first at the first difference in case.
    for (x, y) in a.chars().zip(b.chars()) {
        if x != y {
            return match (x.is_ascii_lowercase(), y.is_ascii_lowercase()) {
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                _ => x.cmp(&y),
            };
        }
    }
    a.len().cmp(&b.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_like_icu() {
        let mut names = vec!["b", "A", "a", "Ba'Kal", "Bakal", "Ba-Kal", "B", "1x", " z"];
        names.sort_by(|a, b| locale_compare(a, b));
        assert_eq!(names, vec![" z", "1x", "a", "A", "b", "B", "Ba-Kal", "Ba'Kal", "Bakal"]);
    }
}
