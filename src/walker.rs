use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use crate::binary::{is_binary, shebang_language};
use crate::gitignore::RuleSet;
use crate::glob::{Pattern, matches_any, strip_dot_slash};

const MAX_LANG_LEN: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Language {
    buf: [u8; MAX_LANG_LEN],
    len: u8,
}

impl Language {
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len as usize]).unwrap()
    }
}

impl From<&str> for Language {
    fn from(value: &str) -> Self {
        let mut buf = [0u8; MAX_LANG_LEN];
        let mut len = 0;
        for c in value.chars() {
            if len == MAX_LANG_LEN {
                break;
            }
            buf[len] = if c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '#' | '.') {
                c as u8
            } else {
                b'_'
            };
            len += 1;
        }
        Self {
            buf,
            len: len as u8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub extension: Language,
}

#[derive(Clone, Copy)]
pub struct Options<'a> {
    pub includes: &'a [Pattern],
    pub excludes: &'a [Pattern],
    pub respect_gitignore: bool,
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

pub fn is_default_skipped(rel: &str) -> bool {
    rel.split('/')
        .any(|part| part.starts_with('.') || BUILD_DIRS.contains(&part))
}

fn literal_dir_prefix(pattern: &str) -> Option<&str> {
    let end = pattern.find(['*', '?', '[', '\\']).unwrap_or(pattern.len());
    let prefix = &pattern[..end];
    let slash = prefix.rfind('/')?;
    Some(&prefix[..slash])
}

fn is_dir_prefix(prefix: &str, path: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with('/'))
}

pub fn explicitly_included(patterns: &[Pattern], rel: &str) -> bool {
    if matches_any(patterns, rel) {
        return true;
    }
    for pattern in patterns {
        let raw = strip_dot_slash(pattern.raw());
        if raw.is_empty() {
            continue;
        }
        if is_dir_prefix(rel, raw) || is_dir_prefix(raw, rel) {
            return true;
        }
        if let Some(prefix) = literal_dir_prefix(raw)
            && !prefix.is_empty()
            && (rel == prefix || is_dir_prefix(prefix, rel))
        {
            return true;
        }
    }
    false
}

fn basename_only_include(patterns: &[Pattern]) -> bool {
    patterns
        .iter()
        .any(|p| !strip_dot_slash(p.raw()).is_empty() && !strip_dot_slash(p.raw()).contains('/'))
}

fn should_skip_dir(rel: &str, opts: Options<'_>, rules: &RuleSet) -> bool {
    if has_component(rel, ".git") {
        return true;
    }
    if matches_any(opts.excludes, rel) {
        return true;
    }
    if is_default_skipped(rel)
        && !explicitly_included(opts.includes, rel)
        && !basename_only_include(opts.includes)
    {
        return true;
    }
    opts.respect_gitignore && rules.is_ignored(rel, true)
}

fn should_skip_file(rel: &str, opts: Options<'_>, rules: &RuleSet) -> bool {
    if has_component(rel, ".git") {
        return true;
    }
    if matches_any(opts.excludes, rel) {
        return true;
    }
    let explicit = explicitly_included(opts.includes, rel);
    if !opts.includes.is_empty() && !explicit {
        return true;
    }
    if is_default_skipped(rel) && !explicit {
        return true;
    }
    opts.respect_gitignore && rules.is_ignored(rel, false)
}

fn visit(
    dir: &Path,
    opts: Options<'_>,
    rules: &mut RuleSet,
    rel_buf: &mut String,
    files: &mut Vec<FileEntry>,
) -> io::Result<()> {
    if opts.respect_gitignore {
        rules.push_dir(dir, rel_buf)?;
    }
    let base = rel_buf.len();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        rel_buf.truncate(base);
        if base != 0 {
            rel_buf.push('/');
        }
        rel_buf.push_str(name);
        let child_rel = rel_buf.as_str();
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            if should_skip_dir(child_rel, opts, rules) {
                continue;
            }
            visit(&entry.path(), opts, rules, rel_buf, files)?;
        } else if kind.is_file() {
            if should_skip_file(child_rel, opts, rules) {
                continue;
            }
            let Ok(mut file) = File::open(entry.path()) else {
                continue;
            };
            let mut head = [0u8; 8192];
            let read = file.read(&mut head).unwrap_or(0);
            let head = &head[..read];
            if is_binary(head) {
                continue;
            }
            let extension = Path::new(child_rel)
                .extension()
                .and_then(|ext| ext.to_str())
                .map(std::borrow::Cow::Borrowed)
                .unwrap_or_else(|| shebang_language(head));
            files.push(FileEntry {
                path: child_rel.to_owned(),
                extension: Language::from(extension.as_ref()),
            });
        }
    }
    rel_buf.truncate(base);
    if opts.respect_gitignore {
        rules.pop_dir();
    }
    Ok(())
}

pub fn collect(root_path: &str, opts: Options<'_>) -> io::Result<Vec<FileEntry>> {
    let mut rules = RuleSet::default();
    let mut files = Vec::new();
    let mut rel_buf = String::with_capacity(256);
    visit(
        Path::new(root_path),
        opts,
        &mut rules,
        &mut rel_buf,
        &mut files,
    )?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glob::parse_all;

    #[test]
    fn default_skip_and_explicit_include() {
        assert!(is_default_skipped(".env"));
        assert!(is_default_skipped(".github/workflows/ci.yml"));
        assert!(is_default_skipped("node_modules"));
        assert!(is_default_skipped("node_modules/foo/bar.js"));
        assert!(is_default_skipped("target/debug/main"));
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
            assert!(is_default_skipped(&format!("{dir}/generated.txt")));
        }
        assert!(!is_default_skipped("src/main.rs"));

        let patterns = parse_all(&["node_modules/foo/bar.js".to_string()]);
        assert!(explicitly_included(&patterns, "node_modules"));
        assert!(explicitly_included(&patterns, "node_modules/foo/bar.js"));
        let patterns = parse_all(&[".github/workflows/ci.yml".to_string()]);
        assert!(explicitly_included(&patterns, ".github"));
        let patterns = parse_all(&["node_modules".to_string()]);
        assert!(explicitly_included(&patterns, "node_modules/foo/bar.js"));
        let patterns = parse_all(&["src/main.rs".to_string()]);
        assert!(!explicitly_included(&patterns, "node_modules"));
        let patterns = parse_all(&["src/*.rs".to_string()]);
        assert!(explicitly_included(&patterns, "src"));
        let patterns = parse_all(&["*.rs".to_string()]);
        assert!(explicitly_included(&patterns, "src/main.rs"));
        assert!(basename_only_include(&patterns));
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
        let rules = RuleSet::default();
        let includes = parse_all(&[".git/**".to_string(), "*.rs".to_string()]);
        let opts = Options {
            includes: &includes,
            excludes: &[],
            respect_gitignore: true,
        };
        assert!(should_skip_dir(".git", opts, &rules));
        assert!(should_skip_file(".git/config", opts, &rules));
        assert!(should_skip_file("a/.git/objects", opts, &rules));
        assert!(!should_skip_file("src/main.rs", opts, &rules));
    }

    #[test]
    fn skip_rules_precedence() {
        let rules = RuleSet::default();
        let includes = parse_all(&["*.rs".to_string()]);
        let excludes = parse_all(&["*.rs".to_string()]);
        let opts = Options {
            includes: &includes,
            excludes: &excludes,
            respect_gitignore: true,
        };
        assert!(should_skip_file("src/main.rs", opts, &rules));
        assert!(!should_skip_dir(".hidden", opts, &rules));
        assert!(!should_skip_dir("node_modules/foo", opts, &rules));
    }

    #[test]
    fn globstar_matches_through_glob() {
        use crate::glob::glob_match;
        assert!(glob_match("docs/**/*.md", "docs/a/b/guide.md"));
    }
}
