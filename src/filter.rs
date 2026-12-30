//! CLI include/exclude policy: decides whether a path is eligible for the prompt.
//!
//! This module owns only `-i` / `-e` / `--hidden` semantics. It never reads
//! `.gitignore` files and does not depend on the ignore engine; the caller
//! passes in the [`IgnoreMatch`] decision from [`crate::ignore::IgnoreRules`].
//! Depends on [`crate::glob`] and [`crate::skip`]; called by
//! [`crate::walker`].

use crate::glob::Pattern;
use crate::skip::{IgnoreMatch, SkipReason};

#[derive(Clone, Copy)]
pub struct Filter<'a> {
    pub includes: &'a [Pattern],
    pub excludes: &'a [Pattern],
    pub hidden: bool,
}

const BUILD_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    "venv",
    "__pycache__",
    "coverage",
    "vendor",
    "bower_components",
    "Pods",
    "DerivedData",
];

pub fn has_component(rel: &str, target: &str) -> bool {
    rel.split('/').any(|part| part == target)
}

/// Lockfiles whose exact base names are skipped by default.
const DEFAULT_SKIP_FILES: &[&str] = &[
    "Cargo.lock",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "pnpm-lock.yml",
    "npm-shrinkwrap.json",
    "bun.lock",
    "bun.lockb",
    "poetry.lock",
    "Pipfile.lock",
    "composer.lock",
    "Gemfile.lock",
    "go.sum",
    "flake.lock",
    "mix.lock",
    "pubspec.lock",
    "Podfile.lock",
];

/// Suffixes of minified bundles skipped by default.
const DEFAULT_SKIP_FILE_SUFFIXES: &[&str] = &[
    ".min.js",
    ".min.mjs",
    ".min.cjs",
    ".min.css",
    ".min.html",
    ".min.svg",
    ".min.ts",
    ".min.tsx",
    ".min.jsx",
];

pub fn default_skip_reason(rel: &str, hidden: bool) -> Option<SkipReason> {
    for part in rel.split('/') {
        if !hidden && part.starts_with('.') {
            return Some(SkipReason::Hidden);
        }
        if BUILD_DIRS.contains(&part) {
            return Some(SkipReason::BuildDir);
        }
    }
    None
}

/// Default per-file-name skip for lockfiles and minified assets at any depth.
/// An explicit `-i` keeps the file and bypasses this check.
pub fn default_file_skip_reason(rel: &str) -> Option<SkipReason> {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if DEFAULT_SKIP_FILES.contains(&name)
        || DEFAULT_SKIP_FILE_SUFFIXES
            .iter()
            .any(|suffix| name.ends_with(suffix))
    {
        return Some(SkipReason::LockOrMinified);
    }
    None
}

fn first_match<'a>(patterns: &'a [Pattern], rel: &str) -> Option<&'a str> {
    let basename = rel.rsplit('/').next().unwrap_or(rel);
    for pattern in patterns {
        if pattern.clean().is_empty() {
            continue;
        }
        let hit = if pattern.basename_only() {
            pattern.matches(basename)
        } else {
            pattern.matches(rel)
        };
        if hit {
            return Some(pattern.clean());
        }
    }
    None
}

fn matches_any(patterns: &[Pattern], rel: &str) -> bool {
    first_match(patterns, rel).is_some()
}

/// True when a pattern matches `rel` itself or one of its parent directories.
/// Selecting a directory selects its entire subtree (`-i src/deep` covers both
/// `src/deep/a.rs` and `src/deep/more/b.rs`; `-i docs/v*` covers `docs/v1/a.md`).
fn matches_self_or_ancestor(patterns: &[Pattern], rel: &str) -> bool {
    let mut prefix = rel;
    loop {
        if matches_any(patterns, prefix) {
            return true;
        }
        match prefix.rfind('/') {
            Some(pos) => prefix = &prefix[..pos],
            None => return false,
        }
    }
}

/// A file is explicitly included when a pattern matches it directly, or when a
/// pattern matches one of its ancestor directories. Directory selection is
/// unified with the pruning probe in [`include_keeps_dir`]: a directory that
/// stays reachable contributes its whole subtree.
pub fn explicitly_included(patterns: &[Pattern], rel: &str) -> bool {
    matches_self_or_ancestor(patterns, rel)
}

/// Sound directory-pruning probe: keep a directory when at least one include
/// pattern could still match some file inside it. Basename-only patterns match
/// at any depth, so they always keep the directory. A pattern that matches the
/// directory or one of its ancestors selects that directory's whole subtree
/// (e.g. `-i src/deep` keeps `src/deep/more`). Otherwise we ask the glob NFA
/// whether a state survives after consuming `dir/`; a surviving state means
/// some descendant path can complete the match. This also covers `**/...`
/// patterns, which have no literal prefix to rely on.
fn include_keeps_dir(patterns: &[Pattern], rel: &str) -> bool {
    if patterns.iter().any(|p| p.basename_only()) || matches_self_or_ancestor(patterns, rel) {
        return true;
    }
    let mut probe = String::with_capacity(rel.len() + 1);
    probe.push_str(rel);
    probe.push('/');
    patterns.iter().any(|p| p.matches_prefix(&probe))
}

/// `dir/**` excludes every descendant of `dir`, so the whole subtree can be
/// pruned instead of testing each file against the pattern.
fn exclude_covers_subtree<'a>(excludes: &'a [Pattern], rel: &str) -> Option<&'a str> {
    excludes.iter().find_map(|p| {
        (p.clean()
            .strip_prefix(rel)
            .is_some_and(|rest| rest == "/**"))
        .then(|| p.clean())
    })
}

impl<'a> Filter<'a> {
    /// Single precedence chain shared by directory and file decisions so
    /// `--dry-run` skip reasons cannot drift between the two paths:
    /// `.git` > `-e` > hidden/build-dir > lock/minified > `.gitignore` > `-i` > include.
    fn skip_reason(
        &self,
        rel: &str,
        is_dir: bool,
        ignored: Option<&IgnoreMatch>,
    ) -> Option<SkipReason> {
        if has_component(rel, ".git") {
            return Some(SkipReason::GitDir);
        }
        let excluded = first_match(self.excludes, rel).or_else(|| {
            is_dir
                .then(|| exclude_covers_subtree(self.excludes, rel))
                .flatten()
        });
        if let Some(pattern) = excluded {
            return Some(SkipReason::Excluded(pattern.to_string()));
        }
        let kept = if is_dir {
            include_keeps_dir(self.includes, rel)
        } else {
            explicitly_included(self.includes, rel)
        };
        if !kept {
            // Report the most specific reason first so `--dry-run` does not
            // hide hidden/build-dir/gitignore skips behind `-i`.
            if let Some(reason) = default_skip_reason(rel, self.hidden) {
                return Some(reason);
            }
            if !is_dir && let Some(reason) = default_file_skip_reason(rel) {
                return Some(reason);
            }
            if let Some(ignored) = ignored {
                return Some(SkipReason::Ignored(ignored.clone()));
            }
            if !self.includes.is_empty() {
                return Some(SkipReason::NotIncluded);
            }
        }
        // Ancestor directories were already checked while descending, so only
        // the path itself needs evaluation here.
        ignored.cloned().map(SkipReason::Ignored)
    }

    pub fn should_skip_dir(&self, rel: &str, ignored: Option<&IgnoreMatch>) -> Option<SkipReason> {
        self.skip_reason(rel, true, ignored)
    }

    pub fn should_skip_file(&self, rel: &str, ignored: Option<&IgnoreMatch>) -> Option<SkipReason> {
        self.skip_reason(rel, false, ignored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glob::parse_all;

    fn filter<'a>(includes: &'a [Pattern], excludes: &'a [Pattern], hidden: bool) -> Filter<'a> {
        Filter {
            includes,
            excludes,
            hidden,
        }
    }

    #[test]
    fn default_skip_and_explicit_include() {
        assert!(default_skip_reason(".env", false).is_some());
        assert!(default_skip_reason(".github/workflows/ci.yml", false).is_some());
        assert!(default_skip_reason("node_modules", false).is_some());
        assert!(default_skip_reason("node_modules/foo/bar.js", false).is_some());
        assert!(default_skip_reason("target/debug/main", false).is_some());
        for dir in [
            "dist",
            "build",
            "out",
            "venv",
            "__pycache__",
            "coverage",
            "vendor",
            "bower_components",
            "Pods",
            "DerivedData",
        ] {
            assert!(default_skip_reason(&format!("{dir}/generated.txt"), false).is_some());
        }
        assert!(default_skip_reason("src/main.rs", false).is_none());
        assert!(default_skip_reason(".env", true).is_none());
        assert!(default_skip_reason(".github/workflows/ci.yml", true).is_none());
        assert!(default_skip_reason("node_modules/foo/bar.js", true).is_some());

        let patterns = parse_all(&["node_modules/foo/bar.js".to_string()]);
        assert!(include_keeps_dir(&patterns, "node_modules"));
        assert!(explicitly_included(&patterns, "node_modules/foo/bar.js"));
        let patterns = parse_all(&[".github/workflows/ci.yml".to_string()]);
        assert!(include_keeps_dir(&patterns, ".github"));
        let patterns = parse_all(&["node_modules".to_string()]);
        assert!(explicitly_included(&patterns, "node_modules/foo/bar.js"));
        let patterns = parse_all(&["src/main.rs".to_string()]);
        assert!(!include_keeps_dir(&patterns, "node_modules"));
        let patterns = parse_all(&["src/*.rs".to_string()]);
        assert!(include_keeps_dir(&patterns, "src"));
        assert!(!include_keeps_dir(&patterns, "src/sub"));
        let patterns = parse_all(&["*.rs".to_string()]);
        assert!(explicitly_included(&patterns, "src/main.rs"));
        assert!(patterns[0].basename_only());
    }

    #[test]
    fn include_pattern_matching_a_directory_keeps_that_subtree() {
        for pattern in ["src/deep", "src/deep/", "docs/v1", "target/debug"] {
            let patterns = parse_all(&[pattern.to_string()]);
            let dir = pattern.trim_end_matches('/');
            assert!(
                include_keeps_dir(&patterns, dir),
                "-i {pattern} should keep directory {dir}"
            );
        }
        let target = parse_all(&["target/debug".to_string()]);
        let f = filter(&target, &[], false);
        assert!(f.should_skip_dir("target", None).is_none());
        assert!(f.should_skip_dir("target/debug", None).is_none());
        let deep = parse_all(&["src/deep".to_string()]);
        let f = filter(&deep, &[], false);
        assert!(f.should_skip_dir("src", None).is_none());
        assert!(f.should_skip_dir("src/deep", None).is_none());
        assert!(f.should_skip_dir("docs", None).is_some());
    }

    #[test]
    fn wildcard_directory_include_selects_its_subtree() {
        for (pattern, file) in [
            ("docs/v*", "docs/v1/a.md"),
            ("src/*", "src/sub/b.rs"),
            ("src/*/b.rs", "src/sub/b.rs"),
            ("src/deep", "src/deep/more/c.rs"),
        ] {
            let patterns = parse_all(&[pattern.to_string()]);
            assert!(
                include_keeps_dir(&patterns, file.rsplit_once('/').unwrap().0),
                "-i {pattern} should keep directory of {file}"
            );
            assert!(
                explicitly_included(&patterns, file),
                "-i {pattern} should include {file}"
            );
        }
        let patterns = parse_all(&["src/*.rs".to_string()]);
        assert!(!explicitly_included(&patterns, "src/sub/b.rs"));
    }

    #[test]
    fn globstar_include_reaches_hidden_dirs() {
        let includes = parse_all(&["**/workflows/*.yml".to_string()]);
        let f = filter(&includes, &[], false);
        assert!(include_keeps_dir(&includes, ".github"));
        assert!(f.should_skip_dir(".github", None).is_none());
        assert!(f.should_skip_dir(".github/workflows", None).is_none());
        assert!(
            f.should_skip_file(".github/workflows/ci.yml", None)
                .is_none()
        );
        assert!(f.should_skip_dir("src", None).is_none());
    }

    #[test]
    fn exclude_subtree_prunes_directory() {
        let excludes = parse_all(&["assets/**".to_string()]);
        let f = filter(&[], &excludes, false);
        assert!(f.should_skip_dir("assets", None).is_some());
        assert!(f.should_skip_dir("assets/img", None).is_some());
        assert!(f.should_skip_dir("src", None).is_none());
    }

    #[test]
    fn hidden_flag_keeps_hidden_dirs() {
        let f = filter(&[], &[], true);
        assert!(f.should_skip_dir(".hidden", None).is_none());
        assert!(f.should_skip_file(".hidden/secret.rs", None).is_none());
        assert!(f.should_skip_dir(".git", None).is_some());
        assert!(f.should_skip_dir("node_modules", None).is_some());
    }

    #[test]
    fn dot_slash_include_is_normalized() {
        let patterns = parse_all(&["./src/main.rs".to_string()]);
        assert!(explicitly_included(&patterns, "src/main.rs"));
    }

    #[test]
    fn git_directory_component_check() {
        assert!(has_component(".git/config", ".git"));
        assert!(has_component("a/.git/objects", ".git"));
        assert!(!has_component(".gitignore", ".git"));
        assert!(!has_component("src/git/main.rs", ".git"));
    }

    #[test]
    fn git_directory_is_always_excluded() {
        let includes = parse_all(&[".git/**".to_string(), "*.rs".to_string()]);
        let f = filter(&includes, &[], false);
        assert!(f.should_skip_dir(".git", None).is_some());
        assert!(f.should_skip_file(".git/config", None).is_some());
        assert!(f.should_skip_file("a/.git/objects", None).is_some());
        assert!(f.should_skip_file("src/main.rs", None).is_none());
    }

    #[test]
    fn skip_rules_precedence() {
        let includes = parse_all(&["*.rs".to_string()]);
        let excludes = parse_all(&["*.rs".to_string()]);
        let f = filter(&includes, &excludes, false);
        assert!(f.should_skip_file("src/main.rs", None).is_some());
        assert!(f.should_skip_dir(".hidden", None).is_none());
        assert!(f.should_skip_dir("node_modules/foo", None).is_none());
    }

    #[test]
    fn ignored_flag_propagates() {
        let f = filter(&[], &[], false);
        assert!(f.should_skip_dir("build", None).is_some());
        assert!(f.should_skip_file("build/out.txt", None).is_some());
        assert!(f.should_skip_dir("src", None).is_none());
    }

    #[test]
    fn skip_reason_precedence_is_shared_by_dirs_and_files() {
        let includes = parse_all(&["*.rs".to_string()]);
        let excludes = parse_all(&["*.tmp".to_string()]);
        let f = filter(&includes, &excludes, false);
        assert_eq!(
            f.should_skip_dir(".git", None),
            f.should_skip_file(".git/config", None)
        );
        assert_eq!(
            f.should_skip_dir("node_modules", None),
            f.should_skip_file("node_modules/a.rs", None)
        );
        assert_eq!(
            f.should_skip_file("node_modules/a.txt", None),
            Some(SkipReason::BuildDir)
        );
        assert_eq!(
            f.should_skip_dir(".hidden", None),
            f.should_skip_file(".hidden/a.rs", None)
        );
        // Basename-only -i keeps ordinary directories traversable, while
        // non-matching files inside them are reported as NotIncluded.
        assert_eq!(f.should_skip_dir("docs", None), None);
        assert_eq!(
            f.should_skip_file("docs/a.md", None),
            Some(SkipReason::NotIncluded)
        );
        assert_eq!(
            f.should_skip_file("docs/a.tmp", None),
            Some(SkipReason::Excluded("*.tmp".to_string()))
        );
    }

    #[test]
    fn default_file_skip_and_explicit_include_override() {
        for name in [
            "Cargo.lock",
            "package-lock.json",
            "yarn.lock",
            "pnpm-lock.yaml",
            "npm-shrinkwrap.json",
            "bun.lockb",
            "poetry.lock",
            "Pipfile.lock",
            "composer.lock",
            "Gemfile.lock",
            "go.sum",
            "flake.lock",
            "app.min.js",
            "app.min.mjs",
            "app.min.cjs",
            "style.min.css",
            "index.min.html",
            "icon.min.svg",
        ] {
            assert_eq!(
                default_file_skip_reason(name),
                Some(SkipReason::LockOrMinified),
                "{name}"
            );
            assert_eq!(
                default_file_skip_reason(&format!("nested/dir/{name}")),
                Some(SkipReason::LockOrMinified),
                "{name}"
            );
        }
        assert_eq!(default_file_skip_reason("Cargo.toml"), None);
        assert_eq!(default_file_skip_reason("minimal.js"), None);
        assert_eq!(default_file_skip_reason("app.min.js.map"), None);
        assert_eq!(default_file_skip_reason("min"), None);

        let f = filter(&[], &[], false);
        assert_eq!(
            f.should_skip_file("nested/Cargo.lock", None),
            Some(SkipReason::LockOrMinified)
        );
        assert_eq!(
            f.should_skip_dir("nested", None),
            None,
            "directories are not skipped by file-name rules"
        );

        let includes = parse_all(&["Cargo.lock".to_string(), "*.min.js".to_string()]);
        let f = filter(&includes, &[], false);
        assert_eq!(f.should_skip_file("Cargo.lock", None), None);
        assert_eq!(f.should_skip_file("assets/app.min.js", None), None);
        assert_eq!(
            f.should_skip_file("assets/style.min.css", None),
            Some(SkipReason::LockOrMinified)
        );

        // -e still wins over -i.
        let excludes = parse_all(&["Cargo.lock".to_string()]);
        assert_eq!(
            filter(&includes, &excludes, false).should_skip_file("Cargo.lock", None),
            Some(SkipReason::Excluded("Cargo.lock".to_string()))
        );
    }

    #[test]
    fn skip_reasons_follow_precedence() {
        let excludes = parse_all(&["*.tmp".to_string(), "assets/**".to_string()]);
        let f = filter(&[], &excludes, false);
        assert_eq!(f.should_skip_dir(".git", None), Some(SkipReason::GitDir));
        assert_eq!(
            f.should_skip_file("docs/a.tmp", None),
            Some(SkipReason::Excluded("*.tmp".to_string()))
        );
        assert_eq!(f.should_skip_dir(".hidden", None), Some(SkipReason::Hidden));
        assert_eq!(
            f.should_skip_dir("node_modules", None),
            Some(SkipReason::BuildDir)
        );
        assert_eq!(
            f.should_skip_dir("assets", None),
            Some(SkipReason::Excluded("assets/**".to_string()))
        );
    }
}
