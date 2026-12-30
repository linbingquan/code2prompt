//! Staged, unstaged and branch diffs plus `--name-only` file lists via the
//! `git` CLI.
//!
//! Owns the shared [`GitDiffError`] and repository check reused by
//! [`crate::gitlog`]; shells out with `-C <path>` and `-c color.ui=never`.
//! Depends on [`crate::cli`] for the range and section types; invoked by
//! `main.rs` and by `--only-changed` through `changed_files`.

use std::io;
use std::process::Command;

use crate::cli::{BranchDiff, GitSection};

#[derive(Debug)]
pub(crate) enum GitDiffError {
    GitNotAvailable,
    NotAGitRepository,
    GitCommandFailed(String),
    Io(io::Error),
}

pub(crate) fn git_io_error(err: io::Error) -> GitDiffError {
    if err.kind() == io::ErrorKind::NotFound {
        GitDiffError::GitNotAvailable
    } else {
        GitDiffError::Io(err)
    }
}

pub(crate) fn check_git_repo(path: &str) -> Result<(), GitDiffError> {
    let check = Command::new("git")
        .args(["-C", path, "rev-parse", "--is-inside-work-tree"])
        .output()
        .map_err(git_io_error)?;
    if !check.status.success() || String::from_utf8_lossy(&check.stdout).trim() != "true" {
        return Err(GitDiffError::NotAGitRepository);
    }
    Ok(())
}

fn diff_command(path: &str) -> Command {
    let mut cmd = Command::new("git");
    cmd.args([
        "-C",
        path,
        "-c",
        "color.ui=never",
        "-c",
        "core.quotepath=false",
        "diff",
        "--no-ext-diff",
        "--no-textconv",
    ]);
    cmd
}

fn run_diff(path: &str, revisions: &[&str]) -> Result<String, GitDiffError> {
    let result = diff_command(path)
        .args(revisions)
        .output()
        .map_err(git_io_error)?;
    if !result.status.success() {
        return Err(GitDiffError::GitCommandFailed(
            String::from_utf8_lossy(&result.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}

/// Returns the staged diff.
///
/// Caller must have validated the repository via `check_git_repo`; otherwise
/// an invalid repository surfaces as `GitCommandFailed` instead of
/// `NotAGitRepository`.
pub fn staged_diff(path: &str) -> Result<String, GitDiffError> {
    run_diff(path, &["--staged"])
}

/// Returns the unstaged diff of tracked files (`git diff` with no revision).
/// Untracked files are never included.
///
/// Caller must have validated the repository via `check_git_repo`.
pub fn unstaged_diff(path: &str) -> Result<String, GitDiffError> {
    run_diff(path, &[])
}

/// Returns the diff between two revisions.
///
/// Caller must have validated the repository via `check_git_repo`; otherwise
/// an invalid repository surfaces as `GitCommandFailed` instead of
/// `NotAGitRepository`.
pub fn branch_diff(path: &str, spec: &BranchDiff) -> Result<String, GitDiffError> {
    // `git diff A B` and `git diff A..B` are equivalent; passing two revision
    // arguments keeps the CLI forms normalized to one git invocation.
    run_diff(path, &[&spec.from, &spec.to])
}

/// Returns the file names changed by a diff section, relative to `path`.
///
/// `--relative` anchors output to `path` (and limits it to `path`'s subtree)
/// even when `path` is a subdirectory of the repository. `-z` keeps unusual
/// file names (spaces, quotes, newlines, non-UTF-8 bytes) unescaped and
/// unambiguously separated. Caller must have validated via `check_git_repo`.
pub fn changed_files(path: &str, section: &GitSection) -> Result<Vec<String>, GitDiffError> {
    let mut cmd = diff_command(path);
    match section {
        GitSection::Staged => {
            cmd.arg("--staged");
        }
        GitSection::Unstaged => {}
        GitSection::BranchDiff(spec) => {
            cmd.args([&spec.from, &spec.to]);
        }
        GitSection::BranchLog(_) => return Ok(Vec::new()),
    }
    cmd.args(["--name-only", "-z", "--relative"]);
    let result = cmd.output().map_err(git_io_error)?;
    if !result.status.success() {
        return Err(GitDiffError::GitCommandFailed(
            String::from_utf8_lossy(&result.stderr).trim().to_string(),
        ));
    }
    // Non-UTF-8 paths are skipped by the walker (`SkipReason::NonUtf8`), so
    // ignoring them here also avoids lossy-decoded false matches.
    Ok(result
        .stdout
        .split(|&byte| byte == 0)
        .filter(|part| !part.is_empty())
        .filter_map(|part| std::str::from_utf8(part).ok())
        .map(String::from)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn non_git_directory_is_rejected() {
        let dir = std::env::temp_dir().join(format!(
            "code2prompt-nogit-{}-{}",
            std::process::id(),
            TEST_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let result = check_git_repo(dir.to_str().unwrap());
        if git::is_available() {
            assert!(matches!(
                result.unwrap_err(),
                GitDiffError::NotAGitRepository
            ));
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn branch_diff_matches_two_dot_range() {
        if !git::is_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "code2prompt-branch-diff-{}-{}",
            std::process::id(),
            TEST_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(&dir)
                    .status()
                    .unwrap()
                    .success(),
                "git {args:?} failed"
            );
        };
        run(&["init", "-q"]);
        fs::write(dir.join("a.txt"), "base\n").unwrap();
        run(&["add", "a.txt"]);
        run(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "base",
        ]);
        let base_branch = String::from_utf8(
            Command::new("git")
                .args(["rev-parse", "--abbrev-ref", "HEAD"])
                .current_dir(&dir)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();
        run(&["checkout", "-q", "-b", "dev"]);
        fs::write(dir.join("a.txt"), "dev\n").unwrap();
        fs::write(dir.join("b.txt"), "hello\n").unwrap();
        run(&["add", "a.txt", "b.txt"]);
        run(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "dev",
        ]);
        run(&["checkout", "-q", &base_branch]);
        run(&["branch", "-q", "-m", "main"]);

        let path = dir.to_str().unwrap();
        let spec = BranchDiff {
            from: "main".into(),
            to: "dev".into(),
        };
        let diff = branch_diff(path, &spec).unwrap();
        assert!(diff.contains("+dev"), "{diff}");
        assert!(diff.contains("+hello"), "{diff}");
        assert!(!diff.contains("+base"), "{diff}");
        let range = String::from_utf8(
            Command::new("git")
                .args([
                    "-C",
                    path,
                    "-c",
                    "color.ui=never",
                    "-c",
                    "core.quotepath=false",
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "main..dev",
                ])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert_eq!(diff, range);

        let bad = BranchDiff {
            from: "no-such-revision".into(),
            to: "dev".into(),
        };
        assert!(matches!(
            branch_diff(path, &bad),
            Err(GitDiffError::GitCommandFailed(_))
        ));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn changed_files_for_sections_and_subdirectory() {
        if !git::is_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "code2prompt-changed-files-{}-{}",
            std::process::id(),
            TEST_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        let run = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(&dir)
                    .status()
                    .unwrap()
                    .success(),
                "git {args:?} failed"
            );
        };
        run(&["init", "-q", "-b", "main"]);
        fs::write(dir.join("sub/base.txt"), "base\n").unwrap();
        fs::write(dir.join("untouched.txt"), "keep\n").unwrap();
        fs::write(dir.join("unstaged.txt"), "before\n").unwrap();
        run(&["add", "."]);
        run(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "base",
        ]);
        run(&["checkout", "-q", "-b", "dev"]);
        fs::write(dir.join("sub/branch.txt"), "branch\n").unwrap();
        run(&["add", "sub/branch.txt"]);
        run(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "dev",
        ]);
        fs::write(dir.join("sub/staged.txt"), "staged\n").unwrap();
        fs::write(dir.join("unstaged.txt"), "unstaged\n").unwrap();
        run(&["add", "sub/staged.txt"]);

        let path = dir.to_str().unwrap();
        assert_eq!(
            changed_files(path, &GitSection::Staged).unwrap(),
            ["sub/staged.txt"]
        );
        assert_eq!(
            changed_files(path, &GitSection::Unstaged).unwrap(),
            ["unstaged.txt"]
        );
        assert_eq!(
            changed_files(
                path,
                &GitSection::BranchDiff(BranchDiff {
                    from: "main".into(),
                    to: "dev".into(),
                })
            )
            .unwrap(),
            ["sub/branch.txt"]
        );
        assert_eq!(
            changed_files(
                path,
                &GitSection::BranchDiff(BranchDiff {
                    from: "main".into(),
                    to: "main".into(),
                })
            )
            .unwrap(),
            Vec::<String>::new()
        );
        let sub = dir.join("sub").to_string_lossy().into_owned();
        assert_eq!(
            changed_files(&sub, &GitSection::Staged).unwrap(),
            ["staged.txt"]
        );
        assert_eq!(
            changed_files(&sub, &GitSection::Unstaged).unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(
            changed_files(
                &sub,
                &GitSection::BranchDiff(BranchDiff {
                    from: "main".into(),
                    to: "dev".into(),
                })
            )
            .unwrap(),
            ["branch.txt"]
        );
        assert!(matches!(
            changed_files(
                path,
                &GitSection::BranchDiff(BranchDiff {
                    from: "no-such-revision".into(),
                    to: "dev".into(),
                })
            ),
            Err(GitDiffError::GitCommandFailed(_))
        ));
        fs::remove_dir_all(&dir).unwrap();
    }

    mod git {
        use std::process::Command;
        pub fn is_available() -> bool {
            Command::new("git").arg("--version").output().is_ok()
        }
    }
}
