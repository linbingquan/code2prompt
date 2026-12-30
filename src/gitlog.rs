//! Branch commit log (`%h %s`) via the `git` CLI.
//!
//! Reuses [`GitDiffError`] and `git_io_error` from [`crate::gitdiff`]; depends
//! on [`crate::cli::BranchDiff`]. Normalizes the `A B` and `A..B` CLI forms to
//! a single `A..B` range because `git log A B` is not a range.

use std::process::Command;

use crate::cli::BranchDiff;
use crate::gitdiff::{GitDiffError, git_io_error};

fn run_log(path: &str, range: &str) -> Result<String, GitDiffError> {
    let result = Command::new("git")
        .args([
            "-C",
            path,
            "-c",
            "color.ui=never",
            "-c",
            "core.quotepath=false",
            "log",
            "--no-decorate",
            "--pretty=tformat:%h %s",
            range,
        ])
        .output()
        .map_err(git_io_error)?;
    if !result.status.success() {
        return Err(GitDiffError::GitCommandFailed(
            String::from_utf8_lossy(&result.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}

/// Returns one-line commit summaries for the `A..B` range.
///
/// Caller must have validated the repository via `check_git_repo`; otherwise
/// an invalid repository surfaces as `GitCommandFailed` instead of
/// `NotAGitRepository`.
pub fn branch_log(path: &str, spec: &BranchDiff) -> Result<String, GitDiffError> {
    // `git log A B` shows every commit reachable from A or B, unlike
    // `git diff A B`. Pass the normalized two-dot range so the 'A B' and
    // 'A..B' CLI forms produce identical commit summaries.
    run_log(path, &spec.spec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn branch_log_matches_two_dot_range() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "code2prompt-branch-log-{}-{}",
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
        let commit = |msg: &str| {
            run(&[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                msg,
            ]);
        };
        run(&["init", "-q"]);
        fs::write(dir.join("a.txt"), "base\n").unwrap();
        run(&["add", "a.txt"]);
        commit("base");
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
        run(&["add", "a.txt"]);
        commit("dev-commit");
        run(&["checkout", "-q", &base_branch]);
        run(&["branch", "-q", "-m", "main"]);
        fs::write(dir.join("c.txt"), "main\n").unwrap();
        run(&["add", "c.txt"]);
        commit("main-commit");

        let path = dir.to_str().unwrap();
        let spec = BranchDiff {
            from: "main".into(),
            to: "dev".into(),
        };
        let log = branch_log(path, &spec).unwrap();
        assert!(log.contains("dev-commit"), "{log}");
        assert!(!log.contains("base"), "{log}");
        assert!(!log.contains("main-commit"), "{log}");
        let expected = String::from_utf8(
            Command::new("git")
                .args([
                    "-C",
                    path,
                    "-c",
                    "color.ui=never",
                    "-c",
                    "core.quotepath=false",
                    "log",
                    "--no-decorate",
                    "--pretty=tformat:%h %s",
                    "main..dev",
                ])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert_eq!(log, expected);

        let bad = BranchDiff {
            from: "no-such-revision".into(),
            to: "dev".into(),
        };
        assert!(matches!(
            branch_log(path, &bad),
            Err(GitDiffError::GitCommandFailed(_))
        ));
        fs::remove_dir_all(&dir).unwrap();
    }
}
