/// Case-insensitive glob with `*` and `?`. Small enough not to warrant a crate.
pub fn matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();

    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut resume = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            resume = ti;
        } else if let Some(s) = star {
            pi = s + 1;
            resume += 1;
            ti = resume;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn has_wildcard(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?')
}

/// Exact (case-insensitive) unless the pattern carries wildcards.
pub fn matches_exact_or_glob(pattern: &str, text: &str) -> bool {
    if has_wildcard(pattern) {
        matches(pattern, text)
    } else {
        pattern.eq_ignore_ascii_case(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_wildcards() {
        assert!(matches("slack", "Slack"));
        assert!(matches("*profile 1*", "Gmail - Profile 1 - Google Chrome"));
        assert!(!matches("*profile 2*", "Gmail - Profile 1 - Google Chrome"));
        assert!(matches("code?", "Code2"));
        assert!(matches("*", "anything"));
        assert!(matches("a*b*c", "aXXbYYc"));
        assert!(!matches("a*b*c", "aXXbYY"));
    }

    #[test]
    fn exact_or_glob() {
        assert!(matches_exact_or_glob("Slack", "slack"));
        assert!(!matches_exact_or_glob("Slack", "slack messenger"));
        assert!(matches_exact_or_glob("Slack*", "slack messenger"));
    }
}
