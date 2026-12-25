use std::fs;
use std::io;
use std::path::Path;

use crate::glob::Pattern;

#[derive(Debug)]
struct Rule {
    pattern: Pattern,
    negated: bool,
    dir_only: bool,
    anchored: bool,
    base: String,
}

impl Rule {
    fn parse(line: &str, base: &str) -> Option<Self> {
        let mut line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let mut negated = false;
        if let Some(rest) = line.strip_prefix('!') {
            negated = true;
            line = rest;
        }
        let mut dir_only = false;
        if line.ends_with('/') && !line.ends_with("\\/") {
            dir_only = true;
            line = &line[..line.len() - 1];
        }
        line = trim_trailing_unescaped_spaces(line);
        if line.is_empty() {
            return None;
        }
        let anchored = line.starts_with('/') || line.contains('/');
        let pattern = line.strip_prefix('/').unwrap_or(line);
        if pattern.is_empty() {
            return None;
        }
        Some(Self {
            pattern: Pattern::parse(pattern),
            negated,
            dir_only,
            anchored,
            base: base.to_string(),
        })
    }

    fn matches(&self, rel: &str, is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }
        let Some(rel_to_base) = relative_to_base(rel, &self.base) else {
            return false;
        };
        if self.anchored {
            self.pattern.matches(rel_to_base)
        } else {
            rel_to_base
                .split('/')
                .any(|component| self.pattern.matches(component))
        }
    }
}

fn trim_trailing_unescaped_spaces(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut end = bytes.len();
    let mut backslashes = 0usize;
    while end > 0 && bytes[end - 1] == b' ' {
        end -= 1;
    }
    while end > 0 && bytes[end - 1] == b'\\' {
        backslashes += 1;
        end -= 1;
    }
    if backslashes % 2 == 1 {
        end += 1;
    }
    &line[..end]
}

fn relative_to_base<'a>(rel: &'a str, base: &str) -> Option<&'a str> {
    if base.is_empty() {
        return Some(rel);
    }
    rel.strip_prefix(base)?.strip_prefix('/')
}

#[derive(Default)]
pub struct RuleSet {
    levels: Vec<Vec<Rule>>,
}

impl RuleSet {
    pub fn push_dir(&mut self, dir: &Path, rel_dir: &str) -> io::Result<()> {
        let content = match fs::read_to_string(dir.join(".gitignore")) {
            Ok(content) => content,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                self.levels.push(Vec::new());
                return Ok(());
            }
            Err(err) => return Err(err),
        };
        let rules = content
            .lines()
            .filter_map(|line| Rule::parse(line, rel_dir))
            .collect();
        self.levels.push(rules);
        Ok(())
    }

    pub fn pop_dir(&mut self) {
        self.levels.pop();
    }

    fn eval(&self, rel: &str, is_dir: bool) -> bool {
        let mut ignored = false;
        for level in &self.levels {
            for rule in level {
                if rule.matches(rel, is_dir) {
                    ignored = !rule.negated;
                }
            }
        }
        ignored
    }

    pub fn is_ignored(&self, rel: &str, is_dir: bool) -> bool {
        let mut start = 0;
        while let Some(pos) = rel[start..].find('/') {
            let ancestor = &rel[..start + pos];
            if !ancestor.is_empty() && self.eval(ancestor, true) {
                return true;
            }
            start += pos + 1;
        }
        self.eval(rel, is_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(lines: &[&str]) -> RuleSet {
        let mut set = RuleSet::default();
        set.levels.push(
            lines
                .iter()
                .filter_map(|line| Rule::parse(line, ""))
                .collect(),
        );
        set
    }

    #[test]
    fn last_match_wins_and_negation_reincludes() {
        let set = rules(&["*.log", "!keep.log", "build/"]);
        assert!(set.is_ignored("build.log", false));
        assert!(!set.is_ignored("keep.log", false));
        assert!(set.is_ignored("build", true));
        assert!(!set.is_ignored("build", false));
        assert!(!set.is_ignored("src/main.rs", false));
    }

    #[test]
    fn excluded_parent_directory_blocks_reinclusion() {
        let set = rules(&["build/", "!build/keep.txt"]);
        assert!(set.is_ignored("build", true));
        assert!(set.is_ignored("build/keep.txt", false));
    }

    #[test]
    fn anchored_and_nested_rules() {
        let set = rules(&["/root_only.txt", "docs/*.tmp"]);
        assert!(set.is_ignored("root_only.txt", false));
        assert!(!set.is_ignored("src/root_only.txt", false));
        assert!(set.is_ignored("docs/a.tmp", false));
        assert!(!set.is_ignored("src/docs/a.tmp", false));
    }

    #[test]
    fn gitignore_globstar_and_escapes() {
        let set = rules(&["**/generated/*.rs", r"\!important.txt", "# comment"]);
        assert!(set.is_ignored("a/b/generated/x.rs", false));
        assert!(set.is_ignored("generated/x.rs", false));
        assert!(set.is_ignored("!important.txt", false));
    }

    #[test]
    fn nested_gitignore_overrides_parent() {
        let mut set = rules(&["*.txt"]);
        set.levels
            .push(vec![Rule::parse("!keep.txt", "src").unwrap()]);
        assert!(set.is_ignored("a.txt", false));
        assert!(set.is_ignored("src/a.txt", false));
        assert!(!set.is_ignored("src/keep.txt", false));
        assert!(set.is_ignored("keep.txt", false));
    }
}
