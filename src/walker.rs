//! Directory traversal orchestration.
//!
//! Owns the recursion and ties together [`Filter`] (CLI include/exclude policy),
//! [`IgnoreRules`] (simplified `.gitignore` engine) and [`reader`] (file
//! reading). It knows nothing about glob syntax or gitignore rule parsing.
//!
//! Builds `IgnoreRules` and `Filter`, recurses through a single `VisitState`
//! context and keeps only lightweight `FileEntry` metadata (no file contents).
//! When `--only-changed` is active it also receives a set of allowed relative
//! paths and prunes directories without changed files; excluded paths produce
//! `SkipReason::NotChanged`. An optional `on_skip` callback reports
//! `SkipReason` for `--dry-run`; when absent, normal stderr warnings are
//! emitted instead. Depends on `filter`, `ignore`, `reader`, `skip` and `glob`;
//! never on `render` or `git`.
//!
//! Decision order for each entry: symlinks are skipped; `ignore.rs` produces
//! `Option<IgnoreMatch>` (files only re-check the path itself because ignored
//! ancestors were pruned); `filter.rs` combines it with `-e`, `-i`, hidden and
//! build-directory rules into the single winning `SkipReason`. `-e` always
//! wins over `-i`, an explicit `-i` overrides hidden/build-dir/lock-minified
//! skips, and `.git/` is always skipped.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use crate::filter::Filter;
use crate::glob::Pattern;
use crate::ignore::IgnoreRules;
use crate::reader::{self, FileEntry, ReadSkip};
use crate::skip::SkipReason;

pub type SkipCallback<'a> = dyn FnMut(&str, bool, SkipReason) + 'a;

pub struct Options<'a> {
    pub includes: &'a [Pattern],
    pub excludes: &'a [Pattern],
    pub respect_gitignore: bool,
    pub hidden: bool,
    /// When set (`--dry-run`), file contents are also mined for fence and
    /// escaped-content lengths so size estimates are exact without a second
    /// read pass. Normal runs leave them zeroed; the renderers recompute what
    /// they need from the content they stream.
    pub estimate_lengths: bool,
    /// When set (`--only-changed`), only these repo-root-relative paths may
    /// enter the scan; other files and directories are skipped.
    pub changed_files: Option<&'a BTreeSet<String>>,
    pub on_skip: Option<&'a mut SkipCallback<'a>>,
}

fn report_skip(
    on_skip: &mut Option<&mut SkipCallback<'_>>,
    rel: &str,
    is_dir: bool,
    reason: SkipReason,
) {
    if let Some(callback) = on_skip.as_deref_mut() {
        callback(rel, is_dir, reason);
    }
}

fn warn_read_skip(warn: &mut dyn Write, rel: &str, skip: &ReadSkip) {
    match skip {
        ReadSkip::TooLarge(limit) => {
            let _ = writeln!(
                warn,
                "warning: skipping '{rel}' (exceeds {} MiB)",
                limit / (1024 * 1024)
            );
        }
        ReadSkip::Binary => {}
        ReadSkip::Unreadable(msg) => {
            let _ = writeln!(warn, "warning: cannot open '{rel}': {msg}");
        }
    }
}

/// True when at least one changed path lies inside `dir` (which is relative
/// to the scan root and has no trailing slash).
fn has_changed_under(changed_files: &BTreeSet<String>, dir: &str) -> bool {
    if dir.is_empty() {
        return true;
    }
    let prefix = format!("{dir}/");
    changed_files
        .range(prefix.clone()..)
        .next()
        .is_some_and(|path| path.starts_with(&prefix))
}

#[derive(Clone, Copy)]
struct ScanPolicy<'a> {
    filter: Filter<'a>,
    rules: Option<&'a IgnoreRules>,
    changed_files: Option<&'a BTreeSet<String>>,
    estimate_lengths: bool,
}

/// Per-walk state threaded through the recursion, so `visit` takes one
/// context instead of a positional argument list that grows with every new
/// traversal concern.
struct VisitState<'a, 'r, 'w> {
    /// Shared read-only decisions for the whole walk; `'r` is independent of
    /// the `on_skip` borrow so locally built `.gitignore` rules can outlive
    /// the borrowed callback.
    policy: ScanPolicy<'r>,
    /// Relative path of the directory being visited, reused across entries.
    rel_buf: String,
    files: Vec<FileEntry>,
    warn: &'w mut dyn Write,
    on_skip: Option<&'a mut SkipCallback<'a>>,
}

fn visit(state: &mut VisitState<'_, '_, '_>, dir: &Path) -> io::Result<()> {
    // Copy the policy out first so no borrow of `state` is held across the
    // recursive call below; the DirGuard borrows only the rules themselves.
    let policy = state.policy;
    let ScanPolicy {
        filter,
        rules,
        changed_files,
        estimate_lengths,
    } = policy;
    // RAII guard keeps the .gitignore level stack balanced with recursion,
    // including on early returns and read errors. The root level is already
    // loaded by IgnoreRules::from_root, so only push levels for subdirectories.
    let _guard = rules.and_then(|rules| {
        if state.rel_buf.is_empty() {
            return None;
        }
        match rules.push_dir(dir, &state.rel_buf) {
            Ok(guard) => Some(guard),
            Err(err) => {
                let _ = writeln!(
                    state.warn,
                    "warning: cannot read .gitignore in '{}': {err}",
                    dir.display()
                );
                None
            }
        }
    });
    let base = state.rel_buf.len();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            if base == 0 {
                return Err(err);
            }
            let _ = writeln!(
                state.warn,
                "warning: cannot read directory '{}': {err}",
                dir.display()
            );
            return Ok(());
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                let _ = writeln!(
                    state.warn,
                    "warning: cannot read entry in '{}': {err}",
                    dir.display()
                );
                continue;
            }
        };
        // Reset the relative path buffer before inspecting this entry so the
        // non-UTF-8 placeholder never inherits the previous entry's path.
        state.rel_buf.truncate(base);
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            let placeholder = if state.rel_buf.is_empty() {
                "<non-UTF-8>".to_string()
            } else {
                format!("{}/<non-UTF-8>", state.rel_buf)
            };
            if state.on_skip.is_some() {
                report_skip(&mut state.on_skip, &placeholder, false, SkipReason::NonUtf8);
            } else {
                let _ = writeln!(
                    state.warn,
                    "warning: skipping non-UTF-8 name '{placeholder}' in '{}'",
                    dir.display()
                );
            }
            continue;
        };
        if base != 0 {
            state.rel_buf.push('/');
        }
        state.rel_buf.push_str(name);
        let child_rel = state.rel_buf.as_str();
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(err) => {
                let msg = format!("cannot stat '{child_rel}': {err}");
                if state.on_skip.is_some() {
                    report_skip(
                        &mut state.on_skip,
                        child_rel,
                        false,
                        SkipReason::Unreadable(msg),
                    );
                } else {
                    let _ = writeln!(state.warn, "warning: {msg}");
                }
                continue;
            }
        };
        if kind.is_symlink() {
            report_skip(&mut state.on_skip, child_rel, false, SkipReason::Symlink);
            continue;
        }
        if kind.is_dir() {
            let ignored = rules.and_then(|r| r.is_ignored(child_rel, true));
            if let Some(reason) = filter.should_skip_dir(child_rel, ignored.as_ref()) {
                report_skip(&mut state.on_skip, child_rel, true, reason);
                continue;
            }
            if let Some(changed) = changed_files
                && !has_changed_under(changed, child_rel)
            {
                report_skip(&mut state.on_skip, child_rel, true, SkipReason::NotChanged);
                continue;
            }
            visit(state, &entry.path())?;
        } else if kind.is_file() {
            let ignored = rules.and_then(|r| r.eval_local(child_rel, false));
            if let Some(reason) = filter.should_skip_file(child_rel, ignored.as_ref()) {
                report_skip(&mut state.on_skip, child_rel, false, reason);
                continue;
            }
            if let Some(changed) = changed_files
                && !changed.contains(child_rel)
            {
                report_skip(&mut state.on_skip, child_rel, false, SkipReason::NotChanged);
                continue;
            }
            match reader::read_entry(&entry.path(), child_rel, estimate_lengths) {
                Ok(entry) => state.files.push(entry),
                Err(skip) => {
                    if state.on_skip.is_some() {
                        report_skip(&mut state.on_skip, child_rel, false, skip.reason());
                    } else {
                        warn_read_skip(state.warn, child_rel, &skip);
                    }
                }
            }
        }
    }
    state.rel_buf.truncate(base);
    Ok(())
}

/// Verify that `root_path` is a directory before scanning (or before
/// `--no-files` skips scanning). A non-directory path falls through to
/// `fs::read_dir` so callers get the original OS error.
pub fn ensure_directory(root_path: &str) -> io::Result<()> {
    let root = Path::new(root_path);
    if !root.is_dir() {
        fs::read_dir(root)?;
    }
    Ok(())
}

pub fn collect(
    root_path: &str,
    opts: Options<'_>,
    warn: &mut dyn Write,
) -> io::Result<Vec<FileEntry>> {
    ensure_directory(root_path)?;
    let root = Path::new(root_path);
    let rules = opts
        .respect_gitignore
        .then(|| IgnoreRules::from_root(root, warn));
    let filter = Filter {
        includes: opts.includes,
        excludes: opts.excludes,
        hidden: opts.hidden,
    };
    let mut state = VisitState {
        policy: ScanPolicy {
            filter,
            rules: rules.as_ref(),
            changed_files: opts.changed_files,
            estimate_lengths: opts.estimate_lengths,
        },
        rel_buf: String::with_capacity(256),
        files: Vec::new(),
        warn,
        on_skip: opts.on_skip,
    };
    visit(&mut state, root)?;
    let mut files = state.files;
    files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}
