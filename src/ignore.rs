//! Simplified `.gitignore` rule engine built on [`crate::glob::Pattern`].
//!
//! Owns `.gitignore` and `<git-dir>/info/exclude` rule parsing, precedence
//! (nested `.gitignore` -> ancestor `.gitignore` -> `info/exclude`) and
//! ancestor loading. `eval` returns `Option<IgnoreMatch>` with the rule source,
//! file, line number and rule text. `IgnoreRules` uses `RefCell` for interior
//! mutability so a shared reference can be threaded through recursion, and
//! `DirGuard` pops the pushed level on drop, keeping the stack balanced on
//! early returns and errors.
//!
//! Supported and explicitly unsupported syntax: see `docs/gitignore.md`.
//! Depends on [`crate::glob`] and [`crate::skip`]; never on the walker or the
//! CLI filter.

use std::borrow::Cow;
use std::cell::RefCell;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use crate::glob::Pattern;
use crate::skip::{IgnoreMatch, IgnoreSource};

#[derive(Debug)]
struct Rule {
    pattern: Pattern,
    negated: bool,
    dir_only: bool,
    anchored: bool,
    /// Trailing unescaped `\` (or an otherwise invalid pattern) is defined as
    /// never matching; git ignores such rules instead of treating the `\` as
    /// a literal character.
    never_match: bool,
    line: usize,
    raw: String,
}

impl Rule {
    fn parse(input: &str, line_no: usize) -> Option<Self> {
        let line_text = input.trim_end_matches('\r');
        let raw = line_text.to_string();
        let mut line = line_text;
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        line = trim_trailing_unescaped_spaces(line);
        if line.is_empty() {
            return None;
        }
        // A trailing odd number of backslashes cannot escape a final character.
        // Per the boundary contract such illegal patterns never match.
        let never_match = has_trailing_unescaped_backslash(line);
        let mut negated = false;
        let mut anchored = false;
        if line.starts_with("\\!") || line.starts_with("\\#") {
            // A backslash-escaped leading '!' or '#' is a literal character.
            line = &line[1..];
        } else {
            if let Some(rest) = line.strip_prefix('!') {
                negated = true;
                line = rest;
            }
            if let Some(rest) = line.strip_prefix('/') {
                anchored = true;
                line = rest;
            }
        }
        let mut dir_only = false;
        if line.ends_with('/') {
            let bytes = line.as_bytes();
            // An odd number of backslashes before the trailing slash means
            // `\/` is escaped (a literal slash in the name), so this is not a
            // directory-only rule and the escape must stay in the pattern.
            let mut escaped = false;
            let mut i = bytes.len() - 1;
            while i > 0 && bytes[i - 1] == b'\\' {
                escaped = !escaped;
                i -= 1;
            }
            if !escaped {
                dir_only = true;
                line = &line[..bytes.len() - 1];
            }
        }
        if line.is_empty() {
            return None;
        }
        // gitignore: any slash other than a leading/trailing one anchors the
        // pattern to the directory containing the .gitignore file.
        if !anchored && line.contains('/') {
            anchored = true;
        }
        Some(Self {
            pattern: Pattern::parse(line),
            negated,
            dir_only,
            anchored,
            never_match,
            line: line_no,
            raw,
        })
    }

    fn matches(&self, rel_to_base: &str, is_dir: bool) -> bool {
        if self.never_match || (self.dir_only && !is_dir) {
            return false;
        }
        if self.anchored {
            self.pattern.matches(rel_to_base)
        } else {
            // Unanchored patterns behave as if prefixed with `**/`: match any
            // single path component at any depth.
            rel_to_base
                .split('/')
                .any(|component| self.pattern.matches(component))
        }
    }
}

/// True when the line ends with an odd run of backslashes (a dangling escape).
fn has_trailing_unescaped_backslash(line: &str) -> bool {
    let backslashes = line.bytes().rev().take_while(|&b| b == b'\\').count();
    backslashes % 2 == 1
}

/// Strip trailing spaces that are not backslash-escaped, as git does, so
/// "foo/ " is still recognized as a directory pattern while "bar\\ " keeps its
/// literal trailing space. An odd number of preceding backslashes means escaped.
fn trim_trailing_unescaped_spaces(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b' ' {
        let mut backslashes = 0usize;
        let mut i = end - 1;
        while i > 0 && bytes[i - 1] == b'\\' {
            backslashes += 1;
            i -= 1;
        }
        if backslashes % 2 == 1 {
            break;
        }
        end -= 1;
    }
    &line[..end]
}

#[derive(Debug)]
enum LevelOrigin {
    /// `.gitignore` at `root/<base>` (or at `root` itself when `base` is empty).
    Sub(String),
    /// `.gitignore` in an ancestor of `root`; `prefix` is `root` relative to
    /// that ancestor, prepended to candidate paths before matching.
    Parent(String),
    /// `.git/info/exclude` anchored at the repository root; `prefix` is `root`
    /// relative to that root. Lowest precedence, below all `.gitignore` files.
    Exclude(String),
}

#[derive(Debug)]
struct Level {
    origin: LevelOrigin,
    display: String,
    source: IgnoreSource,
    rules: Vec<Rule>,
}

impl Level {
    fn candidate<'a>(&self, rel: &'a str) -> Option<Cow<'a, str>> {
        match &self.origin {
            LevelOrigin::Sub(base) => {
                if base.is_empty() {
                    Some(Cow::Borrowed(rel))
                } else {
                    rel.strip_prefix(base.as_str())?
                        .strip_prefix('/')
                        .map(Cow::Borrowed)
                }
            }
            LevelOrigin::Parent(prefix) | LevelOrigin::Exclude(prefix) => {
                if prefix.is_empty() {
                    Some(Cow::Borrowed(rel))
                } else {
                    Some(Cow::Owned(format!("{prefix}/{rel}")))
                }
            }
        }
    }
}

/// Automatically pops the pushed `.gitignore` level when leaving a directory.
pub struct DirGuard<'a> {
    rules: &'a IgnoreRules,
}

impl Drop for DirGuard<'_> {
    fn drop(&mut self) {
        self.rules.levels.borrow_mut().pop();
    }
}

/// The directory stack is interior-mutable so a shared reference can be passed
/// down the recursion while [`DirGuard`] keeps it balanced.
#[derive(Default)]
pub struct IgnoreRules {
    levels: RefCell<Vec<Level>>,
}

impl IgnoreRules {
    /// Load `.gitignore` files from the nearest git repository root down to
    /// `root`, plus `<git-dir>/info/exclude` at repository level. Rules in
    /// deeper `.gitignore` files take precedence over shallower ones, and all
    /// `.gitignore` files take precedence over `info/exclude`, matching git.
    /// Outside a git repository only `root/.gitignore` is read.
    pub fn from_root(root: &Path, warn: &mut dyn Write) -> Self {
        let root = normalize_path(root);
        let mut chain = ancestor_chain(&root);
        chain.reverse();
        let mut levels = Vec::new();

        if let Some(git_root) = chain.first()
            && let Some(git_dir) = git_dir(git_root)
        {
            let exclude = git_dir.join("info/exclude");
            match fs::read_to_string(&exclude) {
                Ok(content) => {
                    let prefix = root
                        .strip_prefix(git_root)
                        .unwrap_or(&root)
                        .to_string_lossy()
                        .into_owned();
                    let display = if git_dir == git_root.join(".git") {
                        ".git/info/exclude".to_string()
                    } else {
                        format!("{}/info/exclude", git_dir.display())
                    };
                    levels.push(Level {
                        origin: LevelOrigin::Exclude(prefix),
                        display,
                        source: IgnoreSource::InfoExclude,
                        rules: parse_rules(&content),
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => {
                    let _ = writeln!(warn, "warning: cannot read '{}': {err}", exclude.display());
                }
            }
        }

        for (idx, dir) in chain.iter().enumerate() {
            let depth = chain.len() - 1 - idx;
            let origin = if *dir == root {
                LevelOrigin::Sub(String::new())
            } else {
                let Ok(rel) = root.strip_prefix(dir) else {
                    continue;
                };
                LevelOrigin::Parent(rel.to_string_lossy().into_owned())
            };
            let display = if *dir == root {
                "<root>/.gitignore".to_string()
            } else {
                format!("{}.gitignore", "../".repeat(depth))
            };
            let parsed = match fs::read_to_string(dir.join(".gitignore")) {
                Ok(content) => parse_rules(&content),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
                Err(err) => {
                    let _ = writeln!(
                        warn,
                        "warning: cannot read .gitignore in '{}': {err}",
                        dir.display()
                    );
                    Vec::new()
                }
            };
            levels.push(Level {
                origin,
                display,
                source: IgnoreSource::Gitignore,
                rules: parsed,
            });
        }
        Self {
            levels: RefCell::new(levels),
        }
    }

    /// Push the `.gitignore` level for a directory below `root`.
    /// A missing `.gitignore` is normal and pushes an empty level.
    pub fn push_dir(&self, dir: &Path, rel_dir: &str) -> io::Result<DirGuard<'_>> {
        let rules = match fs::read_to_string(dir.join(".gitignore")) {
            Ok(content) => content
                .lines()
                .enumerate()
                .filter_map(|(n, line)| Rule::parse(line, n + 1))
                .collect(),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(err),
        };
        let display = if rel_dir.is_empty() {
            "<root>/.gitignore".to_string()
        } else {
            format!("{rel_dir}/.gitignore")
        };
        self.levels.borrow_mut().push(Level {
            origin: LevelOrigin::Sub(rel_dir.to_string()),
            display,
            source: IgnoreSource::Gitignore,
            rules,
        });
        Ok(DirGuard { rules: self })
    }

    /// Evaluate only the path itself, without re-checking ancestor
    /// directories. Callers must already have pruned ignored ancestors (the
    /// walker does); [`Self::is_ignored`] is the variant that also walks the
    /// ancestor chain.
    pub fn eval_local(&self, rel: &str, is_dir: bool) -> Option<IgnoreMatch> {
        self.eval(rel, is_dir)
    }

    fn eval(&self, rel: &str, is_dir: bool) -> Option<IgnoreMatch> {
        // Last match wins: scan deepest level and latest rule first, stop early.
        for level in self.levels.borrow().iter().rev() {
            let Some(candidate) = level.candidate(rel) else {
                continue;
            };
            for rule in level.rules.iter().rev() {
                if rule.matches(&candidate, is_dir) {
                    return (!rule.negated).then(|| IgnoreMatch {
                        file: level.display.clone(),
                        source: level.source,
                        line: rule.line,
                        raw: rule.raw.clone(),
                        via_ancestor: None,
                    });
                }
            }
        }
        None
    }

    pub fn is_ignored(&self, rel: &str, is_dir: bool) -> Option<IgnoreMatch> {
        let mut start = 0;
        while let Some(pos) = rel[start..].find('/') {
            let ancestor = &rel[..start + pos];
            if !ancestor.is_empty()
                && let Some(mut hit) = self.eval(ancestor, true)
            {
                hit.via_ancestor = Some(ancestor.to_string());
                return Some(hit);
            }
            start += pos + 1;
        }
        self.eval(rel, is_dir)
    }
}

fn parse_rules(content: &str) -> Vec<Rule> {
    content
        .lines()
        .enumerate()
        .filter_map(|(n, line)| Rule::parse(line, n + 1))
        .collect()
}

/// Resolve the git directory for `git_root`: `.git/` for ordinary repos, or
/// the `gitdir:` target of a `.git` file in worktrees and submodules.
fn git_dir(git_root: &Path) -> Option<PathBuf> {
    let dot_git = git_root.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        let content = fs::read_to_string(&dot_git).ok()?;
        let target = content
            .lines()
            .next()?
            .trim()
            .strip_prefix("gitdir:")?
            .trim();
        let path = Path::new(target);
        let resolved = if path.is_absolute() {
            path.to_path_buf()
        } else {
            git_root.join(path)
        };
        if resolved.is_dir() {
            return Some(resolved);
        }
    }
    None
}

/// Normalize `.` and `..` without resolving symlinks, so `strip_prefix` on
/// ancestor paths works on both Unix and Windows.
fn normalize_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for component in abs.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Walk upwards until the nearest `.git` directory or file (worktrees and
/// submodules use a `.git` file). Returns only `[root]` when no `.git` is found.
fn ancestor_chain(root: &Path) -> Vec<PathBuf> {
    let mut chain = vec![root.to_path_buf()];
    if root.join(".git").exists() {
        return chain;
    }
    let mut found_git = false;
    let mut cur = root.to_path_buf();
    while let Some(parent) = cur.parent() {
        if parent == cur {
            break;
        }
        chain.push(parent.to_path_buf());
        cur = parent.to_path_buf();
        if cur.join(".git").exists() {
            found_git = true;
            break;
        }
    }
    if !found_git {
        chain.truncate(1);
    }
    chain
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(lines: &[&str]) -> IgnoreRules {
        IgnoreRules {
            levels: RefCell::new(vec![Level {
                origin: LevelOrigin::Sub(String::new()),
                display: "<root>/.gitignore".to_string(),
                source: IgnoreSource::Gitignore,
                rules: lines
                    .iter()
                    .filter_map(|line| Rule::parse(line, 1))
                    .collect(),
            }]),
        }
    }

    #[test]
    fn last_match_wins_and_negation_reincludes() {
        let set = rules(&["*.log", "!keep.log", "build/"]);
        assert!(set.is_ignored("build.log", false).is_some());
        assert!(set.is_ignored("keep.log", false).is_none());
        assert!(set.is_ignored("build", true).is_some());
        assert!(set.is_ignored("build", false).is_none());
        assert!(set.is_ignored("src/main.rs", false).is_none());
    }

    #[test]
    fn excluded_parent_directory_blocks_reinclusion() {
        let set = rules(&["build/", "!build/keep.txt"]);
        assert!(set.is_ignored("build", true).is_some());
        assert!(set.is_ignored("build/keep.txt", false).is_some());
    }

    #[test]
    fn anchored_and_nested_rules() {
        let set = rules(&["/root_only.txt", "docs/*.tmp"]);
        assert!(set.is_ignored("root_only.txt", false).is_some());
        assert!(set.is_ignored("src/root_only.txt", false).is_none());
        assert!(set.is_ignored("docs/a.tmp", false).is_some());
        assert!(set.is_ignored("src/docs/a.tmp", false).is_none());
    }

    #[test]
    fn gitignore_globstar_and_escapes() {
        let set = rules(&[
            "**/generated/*.rs",
            r"\!important.txt",
            r"\#hash.txt",
            "# comment",
        ]);
        assert!(set.is_ignored("a/b/generated/x.rs", false).is_some());
        assert!(set.is_ignored("generated/x.rs", false).is_some());
        assert!(set.is_ignored("a/generated/deep/x.rs", false).is_none());
        assert!(set.is_ignored("!important.txt", false).is_some());
        assert!(set.is_ignored("#hash.txt", false).is_some());
    }

    #[test]
    fn nested_gitignore_overrides_parent() {
        let set = rules(&["*.txt"]);
        set.levels.borrow_mut().push(Level {
            origin: LevelOrigin::Sub("src".to_string()),
            display: "src/.gitignore".to_string(),
            source: IgnoreSource::Gitignore,
            rules: vec![Rule::parse("!keep.txt", 1).unwrap()],
        });
        assert!(set.is_ignored("a.txt", false).is_some());
        assert!(set.is_ignored("src/a.txt", false).is_some());
        assert!(set.is_ignored("src/keep.txt", false).is_none());
        assert!(set.is_ignored("keep.txt", false).is_some());
    }

    #[test]
    fn trailing_spaces_are_trimmed_before_dir_check() {
        let set = rules(&["foo/ ", "bar\\ "]);
        assert!(set.is_ignored("foo", true).is_some());
        assert!(set.is_ignored("foo/x.txt", false).is_some());
        assert!(set.is_ignored("bar ", false).is_some());
        assert!(set.is_ignored("bar", false).is_none());
    }

    #[test]
    fn character_classes_and_globstar_boundaries() {
        let set = rules(&["*.[oa]", "[Dd]ist/", "a/**/b"]);
        assert!(set.is_ignored("main.o", false).is_some());
        assert!(set.is_ignored("src/main.a", false).is_some());
        assert!(set.is_ignored("main.c", false).is_none());
        assert!(set.is_ignored("Dist", true).is_some());
        assert!(set.is_ignored("Dist", false).is_none());
        assert!(set.is_ignored("a/b", false).is_some());
        assert!(set.is_ignored("a/x/y/b", false).is_some());
        assert!(set.is_ignored("a/xb", false).is_none());
    }

    #[test]
    fn trailing_double_star_does_not_match_directory_itself() {
        let set = rules(&["foo/**"]);
        assert!(set.is_ignored("foo", true).is_none());
        assert!(set.is_ignored("foo/bar", false).is_some());
        assert!(set.is_ignored("foo/bar/baz.rs", false).is_some());
    }

    #[test]
    fn parent_gitignore_prefixes_candidate_paths() {
        let set = IgnoreRules {
            levels: RefCell::new(vec![
                Level {
                    origin: LevelOrigin::Parent("sub".to_string()),
                    display: "../.gitignore".to_string(),
                    source: IgnoreSource::Gitignore,
                    rules: vec![
                        Rule::parse("/sub/build", 1).unwrap(),
                        Rule::parse("*.log", 1).unwrap(),
                    ],
                },
                Level {
                    origin: LevelOrigin::Sub(String::new()),
                    display: "<root>/.gitignore".to_string(),
                    source: IgnoreSource::Gitignore,
                    rules: Vec::new(),
                },
            ]),
        };
        assert!(set.is_ignored("build", true).is_some());
        assert!(set.is_ignored("src/build", true).is_none());
        assert!(set.is_ignored("src/debug.log", false).is_some());
    }

    #[test]
    fn push_dir_missing_gitignore_pushes_empty_level() {
        let set = rules(&["*.log"]);
        {
            let _guard = set
                .push_dir(Path::new("code2prompt-no-such-dir"), "sub")
                .unwrap();
            assert!(set.is_ignored("sub/a.log", false).is_some());
            assert!(set.is_ignored("sub/a.rs", false).is_none());
        }
        assert!(set.is_ignored("a.log", false).is_some());
    }

    #[test]
    fn ignore_match_records_rule_location_and_ancestor() {
        let set = rules(&["build/", "!build/keep.txt"]);
        set.levels.borrow_mut().push(Level {
            origin: LevelOrigin::Sub("src".to_string()),
            display: "src/.gitignore".to_string(),
            source: IgnoreSource::Gitignore,
            rules: vec![Rule::parse("*.tmp", 7).unwrap()],
        });
        let hit = set.is_ignored("src/a.tmp", false).unwrap();
        assert_eq!(hit.file, "src/.gitignore");
        assert_eq!(hit.line, 7);
        assert_eq!(hit.raw, "*.tmp");
        assert_eq!(hit.via_ancestor, None);
        assert!(hit.detail().contains("src/.gitignore:7: *.tmp"));

        let hit = set.is_ignored("build/keep.txt", false).unwrap();
        assert_eq!(hit.raw, "build/");
        assert_eq!(hit.via_ancestor.as_deref(), Some("build"));
        assert!(hit.detail().contains("(via 'build')"));
    }

    #[test]
    fn trailing_unescaped_backslash_never_matches_even_when_negated() {
        let set = rules(&["foo\\", "!bar\\"]);
        assert!(set.is_ignored("foo\\", false).is_none());
        assert!(set.is_ignored("bar\\", false).is_none());
    }

    #[test]
    fn info_exclude_is_evaluated_after_all_gitignore_levels() {
        let set = IgnoreRules {
            levels: RefCell::new(vec![
                Level {
                    origin: LevelOrigin::Exclude("sub".to_string()),
                    display: ".git/info/exclude".to_string(),
                    source: IgnoreSource::InfoExclude,
                    rules: vec![
                        Rule::parse("*.tmp", 1).unwrap(),
                        Rule::parse("!a.log", 2).unwrap(),
                    ],
                },
                Level {
                    origin: LevelOrigin::Parent("sub".to_string()),
                    display: "../.gitignore".to_string(),
                    source: IgnoreSource::Gitignore,
                    rules: vec![Rule::parse("*.log", 1).unwrap()],
                },
                Level {
                    origin: LevelOrigin::Sub(String::new()),
                    display: "<root>/.gitignore".to_string(),
                    source: IgnoreSource::Gitignore,
                    rules: vec![Rule::parse("!keep.log", 1).unwrap()],
                },
            ]),
        };
        let hit = set.is_ignored("a.log", false).unwrap();
        assert_eq!(hit.source, IgnoreSource::Gitignore);
        assert!(hit.detail().starts_with(".gitignore ../.gitignore:1:"));
        assert!(set.is_ignored("keep.log", false).is_none());
        let hit = set.is_ignored("x.tmp", false).unwrap();
        assert_eq!(hit.source, IgnoreSource::InfoExclude);
        assert!(
            hit.detail()
                .starts_with(".git/info/exclude .git/info/exclude:1:")
        );
    }
}
