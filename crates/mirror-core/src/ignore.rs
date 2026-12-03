use std::fs;
use std::path::Path;

pub const IGNORE_FILE_NAME: &str = ".mirrorignore";

#[derive(Debug, Clone)]
struct Rule {
    pattern: String,
    negated: bool,
    dir_only: bool,
    anchored: bool,
    has_slash: bool,
}

/// Gitignore-style path exclusion matcher loaded from `<root>/.mirrorignore`.
#[derive(Debug, Clone, Default)]
pub struct IgnoreRules {
    rules: Vec<Rule>,
}

impl IgnoreRules {
    pub fn load_from_root(root: &Path) -> Self {
        let mut content = String::from(".DS_Store\n.mirror-*\n");
        if let Ok(extra) = fs::read_to_string(root.join(IGNORE_FILE_NAME)) {
            content.push('\n');
            content.push_str(&extra);
        }
        Self::parse(&content)
    }

    pub fn parse(raw: &str) -> Self {
        let mut rules = Vec::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let (negated, rest) = match trimmed.strip_prefix('!') {
                Some(r) => (true, r),
                None => (false, trimmed),
            };
            let (dir_only, rest) = match rest.strip_suffix('/') {
                Some(r) => (true, r),
                None => (false, rest),
            };
            let (anchored, rest) = match rest.strip_prefix('/') {
                Some(r) => (true, r),
                None => (false, rest),
            };
            if rest.is_empty() {
                continue;
            }
            rules.push(Rule {
                pattern: rest.to_string(),
                negated,
                dir_only,
                anchored,
                has_slash: rest.contains('/'),
            });
        }
        Self { rules }
    }

    pub fn is_ignored(&self, rel_path: &str, is_dir: bool) -> bool {
        if rel_path.is_empty() || rel_path == "." || rel_path == IGNORE_FILE_NAME {
            return false;
        }
        let mut ignored = false;
        for rule in &self.rules {
            if rule.dir_only && !is_dir {
                // Directory-only rule also ignores files inside matching ancestor directories.
                if matches_any_ancestor(&rule.pattern, rule.anchored, rule.has_slash, rel_path) {
                    ignored = !rule.negated;
                }
                continue;
            }
            if rule_matches(rule, rel_path) {
                ignored = !rule.negated;
            }
        }
        ignored
    }
}

fn matches_any_ancestor(pattern: &str, anchored: bool, has_slash: bool, rel_path: &str) -> bool {
    let mut slice = rel_path;
    while let Some(idx) = slice.rfind('/') {
        slice = &slice[..idx];
        let dir_rule = Rule {
            pattern: pattern.to_string(),
            negated: false,
            dir_only: false,
            anchored,
            has_slash,
        };
        if rule_matches(&dir_rule, slice) {
            return true;
        }
    }
    false
}

fn rule_matches(rule: &Rule, rel_path: &str) -> bool {
    if rule.anchored || rule.has_slash {
        glob_match(&rule.pattern, rel_path)
    } else {
        // Match basename or any path segment (standard gitignore behavior for bare patterns like `*.log` or `node_modules`).
        rel_path.split('/').any(|seg| glob_match(&rule.pattern, seg))
    }
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();
    glob_match_slice(&pat, &txt)
}

fn glob_match_slice(pat: &[char], txt: &[char]) -> bool {
    if pat.is_empty() {
        return txt.is_empty();
    }
    // Handle `**` matching across `/` boundaries.
    if pat.len() >= 2 && pat[0] == '*' && pat[1] == '*' {
        let mut next_pat = &pat[2..];
        if next_pat.first() == Some(&'/') {
            next_pat = &next_pat[1..];
        }
        if glob_match_slice(next_pat, txt) {
            return true;
        }
        for i in 1..=txt.len() {
            if glob_match_slice(next_pat, &txt[i..]) {
                return true;
            }
        }
        return false;
    }
    match pat[0] {
        '*' => {
            if glob_match_slice(&pat[1..], txt) {
                return true;
            }
            for i in 0..txt.len() {
                if txt[i] == '/' {
                    break;
                }
                if glob_match_slice(&pat[1..], &txt[i + 1..]) {
                    return true;
                }
            }
            false
        }
        '?' => !txt.is_empty() && txt[0] != '/' && glob_match_slice(&pat[1..], &txt[1..]),
        c => !txt.is_empty() && txt[0] == c && glob_match_slice(&pat[1..], &txt[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_globs_directories_anchors_and_negations() {
        let rules = IgnoreRules::parse(
            r#"
            # build artifacts
            *.tmp
            node_modules/
            /root-only.log
            dist/**
            !important.tmp
            "#,
        );

        assert!(rules.is_ignored("scratch.tmp", false));
        assert!(rules.is_ignored("sub/scratch.tmp", false));
        assert!(!rules.is_ignored("important.tmp", false));

        assert!(rules.is_ignored("node_modules", true));
        assert!(rules.is_ignored("node_modules/pkg/index.js", false));
        assert!(rules.is_ignored("web/node_modules", true));
        assert!(!rules.is_ignored("node_modules", false));

        assert!(rules.is_ignored("root-only.log", false));
        assert!(!rules.is_ignored("nested/root-only.log", false));

        assert!(rules.is_ignored("dist/a/b/c.js", false));
        assert!(!rules.is_ignored(".mirrorignore", false));
    }
}
