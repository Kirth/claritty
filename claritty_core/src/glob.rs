//! Patterns for names.

/// Whether text matches a pattern in which `*` stands for anything and `?` for one character. Case
/// does not matter.
pub fn glob(pattern: &str, text: &str) -> bool {
    let lower = |text: &str| text.to_lowercase().chars().collect::<Vec<_>>();
    let (pattern, text) = (lower(pattern), lower(text));

    let (mut p, mut t) = (0, 0);
    // Where to go on if the last `*` has to take one more character.
    let mut retry = None;
    while t < text.len() {
        match pattern.get(p) {
            Some('*') => {
                p += 1;
                retry = Some((p, t));
            },
            Some(c) if *c == '?' || *c == text[t] => {
                p += 1;
                t += 1;
            },
            _ => {
                let Some((star, start)) = retry else { return false };
                (p, t) = (star, start + 1);
                retry = Some((star, start + 1));
            },
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        for (pattern, text) in [
            ("*prod*", "api-PROD-1"),
            ("*", ""),
            ("api-?", "api-1"),
            ("deploy@*", "deploy@web"),
            ("a*b*c", "aXbXbYc"),
            ("**x", "x"),
        ] {
            assert!(glob(pattern, text), "{pattern} {text}");
        }
        for (pattern, text) in [("prod", "prod-1"), ("api-?", "api-"), ("a*b", "abc"), ("", "x")] {
            assert!(!glob(pattern, text), "{pattern} {text}");
        }
    }
}
