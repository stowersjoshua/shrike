//! The small glob language of `owns`: `*` within one path segment, `**` for any number of segments.

pub fn matches(pattern: &str, path: &str) -> bool {
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    segments(&pattern, &path, &|a, b| wild(a.as_bytes(), b.as_bytes(), false))
}

/// Whether some path could match both patterns.
pub fn overlap(a: &str, b: &str) -> bool {
    let a: Vec<&str> = a.split('/').collect();
    let b: Vec<&str> = b.split('/').collect();
    segments(&a, &b, &|a, b| wild(a.as_bytes(), b.as_bytes(), true))
}

fn segments(a: &[&str], b: &[&str], same: &dyn Fn(&str, &str) -> bool) -> bool {
    match (a.split_first(), b.split_first()) {
        (None, None) => true,
        (Some((&"**", rest)), _) => {
            segments(rest, b, same) || b.split_first().is_some_and(|(_, b)| segments(a, b, same))
        }
        (_, Some((&"**", rest))) => {
            segments(a, rest, same) || a.split_first().is_some_and(|(_, a)| segments(a, b, same))
        }
        (Some((x, a)), Some((y, b))) => same(x, y) && segments(a, b, same),
        _ => false,
    }
}

/// Matches `*` in `a`, and also in `b` when `both` are patterns.
fn wild(a: &[u8], b: &[u8], both: bool) -> bool {
    match (a.split_first(), b.split_first()) {
        (None, None) => true,
        (Some((b'*', rest)), _) => {
            wild(rest, b, both) || b.split_first().is_some_and(|(_, b)| wild(a, b, both))
        }
        (_, Some((b'*', rest))) if both => {
            wild(a, rest, both) || a.split_first().is_some_and(|(_, a)| wild(a, b, both))
        }
        (Some((x, a)), Some((y, b))) => x == y && wild(a, b, both),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_like_a_reader_expects() {
        assert!(matches("crates/api/**", "crates/api/src/lib.rs"));
        assert!(matches("xtask/src/shot*", "xtask/src/shot.rs"));
        assert!(matches("**/*.rs", "lib.rs"));
        assert!(!matches("crates/api/**", "crates/api-extra/src/lib.rs"));
        assert!(!matches("xtask/src/shot*", "xtask/src/shot/deep.rs"));
        assert!(!matches("Cargo.toml", "crates/api/Cargo.toml"));
        assert!(!matches("a", "*"), "a star in a file name is not a wildcard");
    }

    #[test]
    fn overlap_is_symmetric_and_exact() {
        for (a, b, expected) in [
            ("xtask/**", "xtask/src/shot*", true),
            ("crates/ui-*/**", "crates/ui-kit/src/*.rs", true),
            ("crates/api/**", "crates/app/**", false),
            ("data/**", "data/**", true),
            ("docs/*.md", "docs/adr/*.md", false),
            ("a*c", "ab*", true),
        ] {
            assert_eq!(overlap(a, b), expected, "{a} {b}");
            assert_eq!(overlap(b, a), expected, "{b} {a}");
        }
    }
}
