use std::io;
use std::process::Command;

#[derive(Debug)]
pub enum GitDiffError {
    GitNotAvailable,
    NotAGitRepository,
    GitDiffFailed(String),
    Io(io::Error),
}

pub fn staged_diff(path: &str) -> Result<String, GitDiffError> {
    let check = Command::new("git")
        .args(["-C", path, "rev-parse", "--is-inside-work-tree"])
        .output()
        .map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                GitDiffError::GitNotAvailable
            } else {
                GitDiffError::Io(err)
            }
        })?;
    if !check.status.success() || String::from_utf8_lossy(&check.stdout).trim() != "true" {
        return Err(GitDiffError::NotAGitRepository);
    }

    let result = Command::new("git")
        .args(["-C", path, "diff", "--staged"])
        .output()
        .map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                GitDiffError::GitNotAvailable
            } else {
                GitDiffError::Io(err)
            }
        })?;
    if !result.status.success() {
        return Err(GitDiffError::GitDiffFailed(
            String::from_utf8_lossy(&result.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn non_git_directory_is_rejected() {
        let dir = std::env::temp_dir().join(format!("code2prompt-nogit-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let result = staged_diff(dir.to_str().unwrap());
        if git::is_available() {
            assert!(matches!(
                result.unwrap_err(),
                GitDiffError::NotAGitRepository
            ));
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    mod git {
        use std::process::Command;
        pub fn is_available() -> bool {
            Command::new("git").arg("--version").output().is_ok()
        }
    }
}
