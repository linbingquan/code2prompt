//! `--dry-run` scan report: counts, per-path skip reasons, byte totals, top
//! largest files and ignored-directory statistics, written to stderr without
//! touching stdout, `-O` files or the clipboard.
//!
//! Consumes metadata produced by [`crate::walker`] and [`crate::render`]
//! (`FileEntry`, `ActiveDiff`) plus structured skip reasons from
//! [`crate::skip`]; writes only to stderr and never touches the filesystem.

use std::collections::BTreeMap;
use std::io::{self, Write};

use crate::reader;
use crate::render::ActiveDiff;
use crate::skip;
use crate::utils;

/// Number of largest files and ignored directories shown in `--dry-run`.
const DRY_RUN_TOP_N: usize = 10;

/// All ancestor directories of a slash-separated path, longest first.
fn dir_ancestors(rel: &str) -> impl Iterator<Item = &str> {
    let mut rest = rel;
    std::iter::from_fn(move || {
        let pos = rest.rfind('/')?;
        rest = &rest[..pos];
        Some(rest)
    })
}

pub(crate) fn print_dry_run(
    files: &[reader::FileEntry],
    skips: &[(String, bool, skip::SkipReason)],
    diffs: &[ActiveDiff],
    instructions: Option<&str>,
    estimated_prompt_bytes: usize,
) {
    let mut stderr = io::stderr().lock();
    if instructions.is_some_and(|content| !content.is_empty()) {
        let _ = writeln!(stderr, "Instructions: included");
    }
    let _ = writeln!(stderr, "Dry run: {} file(s) included", files.len());
    for file in files {
        let _ = writeln!(stderr, "  include  {}", file.path);
    }
    let _ = writeln!(stderr, "Skipped {} path(s):", skips.len());
    let width = skips
        .iter()
        .map(|(rel, is_dir, _)| rel.chars().count() + usize::from(*is_dir))
        .max()
        .unwrap_or(0);
    for (rel, is_dir, reason) in skips {
        let name = if *is_dir {
            format!("{rel}/")
        } else {
            rel.clone()
        };
        let _ = writeln!(stderr, "  skip  {name:<width$}  {}", reason.detail());
    }
    let mut counts = BTreeMap::new();
    for (_, _, reason) in skips {
        *counts.entry(reason.category()).or_insert(0usize) += 1;
    }
    let summary: Vec<String> = counts
        .iter()
        .map(|(category, count)| format!("{count} {category}"))
        .collect();
    let summary = if summary.is_empty() {
        String::new()
    } else {
        format!(" ({})", summary.join(", "))
    };
    let _ = writeln!(
        stderr,
        "Summary: {} included, {} skipped{summary}",
        files.len(),
        skips.len()
    );

    let total_source_bytes: u64 = files.iter().map(|file| file.size).sum();
    let _ = writeln!(
        stderr,
        "Total source bytes: {} ({}) in {} file(s)",
        total_source_bytes,
        utils::human_bytes(total_source_bytes),
        files.len()
    );
    let _ = writeln!(
        stderr,
        "Estimated prompt bytes: {} ({})",
        estimated_prompt_bytes,
        utils::human_bytes(u64::try_from(estimated_prompt_bytes).unwrap_or(u64::MAX))
    );

    if !files.is_empty() {
        let mut largest: Vec<&reader::FileEntry> = files.iter().collect();
        largest.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
        let shown = DRY_RUN_TOP_N.min(largest.len());
        let _ = writeln!(stderr, "Top {shown} largest files:");
        for file in largest.into_iter().take(DRY_RUN_TOP_N) {
            let _ = writeln!(
                stderr,
                "  {:>10}  {}",
                utils::human_bytes(file.size),
                file.path
            );
        }
    }

    let mut ignored_dirs: Vec<(&str, &skip::SkipReason)> = skips
        .iter()
        .filter(|(_, is_dir, _)| *is_dir)
        .map(|(rel, _, reason)| (rel.as_str(), reason))
        .collect();
    if !ignored_dirs.is_empty() {
        // Count each skipped path under the deepest ignored ancestor once.
        let mut descendants = BTreeMap::<&str, usize>::new();
        for (rel, _, _) in skips {
            if let Some(dir) = dir_ancestors(rel)
                .find(|ancestor| ignored_dirs.iter().any(|(ignored, _)| ignored == ancestor))
            {
                *descendants.entry(dir).or_insert(0) += 1;
            }
        }
        let mut dir_counts = BTreeMap::new();
        for (_, reason) in &ignored_dirs {
            *dir_counts.entry(reason.category()).or_insert(0usize) += 1;
        }
        let categories: Vec<String> = dir_counts
            .iter()
            .map(|(category, count)| format!("{count} {category}"))
            .collect();
        let total_descendants: usize = descendants.values().sum();
        let nested = if total_descendants > 0 {
            format!(", {total_descendants} nested skipped path(s)")
        } else {
            String::new()
        };
        let _ = writeln!(
            stderr,
            "Ignored directories: {} directory(s){nested} ({})",
            ignored_dirs.len(),
            categories.join(", ")
        );
        ignored_dirs.sort_by(|(an, _), (bn, _)| {
            descendants
                .get(*bn)
                .copied()
                .unwrap_or(0)
                .cmp(&descendants.get(*an).copied().unwrap_or(0))
                .then_with(|| an.cmp(bn))
        });
        let shown = DRY_RUN_TOP_N.min(ignored_dirs.len());
        let _ = writeln!(stderr, "Top {shown} ignored directories:");
        for (dir, reason) in ignored_dirs.into_iter().take(DRY_RUN_TOP_N) {
            let _ = writeln!(
                stderr,
                "  {:>4} skipped  {}/  {}",
                descendants.get(dir).copied().unwrap_or(0),
                dir,
                reason.detail()
            );
        }
    }

    for diff in diffs {
        if diff.section().has_content() {
            let _ = writeln!(stderr, "{}: included", diff.dry_run_label);
        }
    }
}
