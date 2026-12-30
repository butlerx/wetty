//! OpenSSH's patterns: `*` and `?`, and comma-separated lists with `!`.

/// Whether `value` matches one pattern.
pub(super) fn matches(pattern: &str, value: &str) -> bool {
    let (pattern, value) = (pattern.as_bytes(), value.as_bytes());
    let (mut p, mut v) = (0, 0);
    // Where to resume when a `*` has to swallow one more character.
    let mut star = None;
    while v < value.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p + 1, v));
                p += 1;
            }
            Some(c) if *c == b'?' || *c == value[v] => {
                p += 1;
                v += 1;
            }
            _ => {
                let Some((after, swallowed)) = star else {
                    return false;
                };
                p = after;
                v = swallowed + 1;
                star = Some((after, v));
            }
        }
    }
    pattern[p..].iter().all(|c| *c == b'*')
}

/// Whether `value` matches a list: one pattern has to, and no `!` pattern may.
pub(super) fn list_matches(list: &str, value: &str) -> bool {
    let (refused, accepted): (Vec<_>, Vec<_>) = list
        .split(',')
        .map(str::trim)
        .partition(|pattern| pattern.starts_with('!'));
    accepted.iter().any(|pattern| matches(pattern, value))
        && !refused.iter().any(|pattern| matches(&pattern[1..], value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcards_match_and_everything_else_is_literal() {
        for (pattern, value, expected) in [
            ("*", "", true),
            ("*.example.com", "a.b.example.com", true),
            ("*.example.com", "example.com", false),
            ("web?", "web1", true),
            ("web?", "web", false),
            ("a*b*c", "aXbXbXc", true),
            ("a*b*c", "aXbXb", false),
            ("[host]:22*", "[host]:2222", true),
            ("[host]:22*", "h:2222", false),
        ] {
            assert_eq!(matches(pattern, value), expected, "{pattern} {value}");
        }
    }

    #[test]
    fn a_negated_pattern_wins_over_the_rest_of_its_list() {
        assert!(list_matches(
            "*.example.com,!bad.example.com",
            "a.example.com"
        ));
        assert!(!list_matches(
            "*.example.com,!bad.example.com",
            "bad.example.com"
        ));
        assert!(!list_matches("!bad.example.com", "a.example.com"));
    }
}
