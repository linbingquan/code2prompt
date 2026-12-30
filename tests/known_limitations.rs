//! Behavior lock for the explicitly unsupported `.gitignore` syntax listed in
//! README's Known Limitations. Each test fixes the current behavior so it
//! cannot drift silently, and cross-checks `git check-ignore -v --no-index`
//! where git has a comparable verdict.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    path: PathBuf,
    xdg: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "code2prompt-limits-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        let xdg = path.join(".xdg");
        fs::create_dir_all(&xdg).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&path)
                .env("GIT_CONFIG_GLOBAL", xdg.join("gitconfig"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("XDG_CONFIG_HOME", &xdg)
                .status()
                .unwrap()
                .success()
        );
        Self { path, xdg }
    }

    fn write(&self, rel: &str, content: impl AsRef<[u8]>) {
        let full = self.path.join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }

    fn arg(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }

    /// `git check-ignore -v --no-index --stdin -z` parsed into ignored paths.
    fn git_ignored(&self, paths: &[&str]) -> HashSet<String> {
        let mut child = Command::new("git")
            .args([
                "-C",
                self.arg().as_str(),
                "check-ignore",
                "-v",
                "--no-index",
                "--stdin",
                "-z",
            ])
            .env("GIT_CONFIG_GLOBAL", self.xdg.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("XDG_CONFIG_HOME", &self.xdg)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input: Vec<u8> = paths
            .iter()
            .flat_map(|p| p.as_bytes().iter().copied().chain(std::iter::once(0)))
            .collect();
        child.stdin.take().unwrap().write_all(&input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            matches!(output.status.code(), Some(0 | 1)),
            "git check-ignore failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let fields: Vec<&[u8]> = output.stdout.split(|&b| b == 0).collect();
        let mut ignored = HashSet::new();
        for [_, _, pattern, path] in fields.as_chunks::<4>().0 {
            let pattern = String::from_utf8_lossy(pattern);
            if !pattern.starts_with('!') {
                ignored.insert(String::from_utf8_lossy(path).into_owned());
            }
        }
        ignored
    }

    /// Run `code2prompt --dry-run` without `-i` and map each reported path to
    /// `include` or its skip category.
    fn engine_verdicts(&self) -> HashMap<String, String> {
        let output = Command::new(env!("CARGO_BIN_EXE_code2prompt"))
            .arg(self.arg())
            .arg("--dry-run")
            .env("GIT_CONFIG_GLOBAL", self.xdg.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("XDG_CONFIG_HOME", &self.xdg)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "code2prompt --dry-run failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8(output.stderr).unwrap();
        let mut verdicts = HashMap::new();
        for line in stderr.lines() {
            if let Some(path) = line.strip_prefix("  include  ") {
                verdicts.insert(path.to_string(), "include".to_string());
            } else if let Some(rest) = line.strip_prefix("  skip  ") {
                let mut parts = rest.split_whitespace();
                let name = parts.next().unwrap();
                let reason = parts.next().unwrap_or("");
                verdicts.insert(name.to_string(), reason.to_string());
            }
        }
        verdicts
    }

    fn engine_ignored(&self, paths: &[&str]) -> HashSet<String> {
        let verdicts = self.engine_verdicts();
        let mut ignored = HashSet::new();
        for path in paths {
            let mut is_ignored = verdicts
                .get(*path)
                .is_some_and(|r| r == ".gitignore" || r == ".git/info/exclude");
            if !is_ignored && !verdicts.contains_key(*path) {
                // An ignored ancestor directory prunes the whole subtree.
                let mut parts = path.split('/').peekable();
                let mut acc = String::new();
                while let Some(part) = parts.next() {
                    if !acc.is_empty() {
                        acc.push('/');
                    }
                    acc.push_str(part);
                    if parts.peek().is_some()
                        && verdicts
                            .get(format!("{acc}/").as_str())
                            .is_some_and(|r| r == ".gitignore" || r == ".git/info/exclude")
                    {
                        is_ignored = true;
                        break;
                    }
                }
            }
            if is_ignored {
                ignored.insert((*path).to_string());
            }
        }
        ignored
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn assert_matches_git(fx: &Fixture, paths: &[&str]) {
    let expected = fx.git_ignored(paths);
    let actual = fx.engine_ignored(paths);
    assert_eq!(actual, expected, "engine vs git check-ignore");
}

#[test]
fn a_star_star_b_degrades_to_plain_star() {
    let fx = Fixture::new("mixed-globstar");
    fx.write(".gitignore", "a**b\n");
    fx.write("axb", "x");
    fx.write("a/xb", "x");
    fs::create_dir_all(fx.path.join("a/x")).unwrap();
    fx.write("a/x/b", "x");
    // A file literally named `a**b` cannot exist on Windows, where `*` is
    // banned by the filesystem (ERROR_INVALID_NAME). Only that leg of the
    // case is unavailable there; the globstar-degradation and the no-crossing
    // rule are still pinned.
    #[cfg(not(windows))]
    {
        fx.write("a**b", "x");
        let paths = ["axb", "a**b", "a/xb", "a/x/b"];
        assert_matches_git(&fx, &paths);
        let actual = fx.engine_ignored(&paths);
        assert!(actual.contains("axb"));
        assert!(actual.contains("a**b"));
        assert!(!actual.contains("a/x/b"), "a**b must not cross '/'");
    }
    #[cfg(windows)]
    {
        let paths = ["axb", "a/xb", "a/x/b"];
        assert_matches_git(&fx, &paths);
        let actual = fx.engine_ignored(&paths);
        assert!(actual.contains("axb"));
        assert!(!actual.contains("a/x/b"), "a**b must not cross '/'");
    }
}

#[test]
fn trailing_backslash_is_an_illegal_pattern_that_never_matches() {
    let fx = Fixture::new("trailing-backslash");
    fx.write(".gitignore", "foo\\\n!bar\\\n");
    fx.write("foo", "x");
    fx.write("bar", "x");
    // Names with a trailing separator are not creatable on Windows at all
    // (ERROR_DIRECTORY), so the illegal-pattern verdict is probed on the
    // names Windows can hold; the .gitignore content itself is identical.
    #[cfg(not(windows))]
    {
        fx.write("foo\\", "x");
        fx.write("foo\\\\", "x");
        fx.write("bar\\", "x");
        let paths = ["foo\\", "foo", "foo\\\\", "bar\\"];
        assert_matches_git(&fx, &paths);
        assert!(fx.engine_ignored(&paths).is_empty());
    }
    #[cfg(windows)]
    {
        let paths = ["foo", "bar"];
        assert_matches_git(&fx, &paths);
        assert!(fx.engine_ignored(&paths).is_empty());
    }
}

/// Creating a directory symlink needs `SeCreateSymbolicLinkPrivilege` on
/// Windows, and a plain stand-in directory makes the `symlink` verdict false
/// by construction, so this premise only exists on unix.
#[cfg(not(unix))]
#[test]
fn symlink_directory_gitignore_is_not_followed() {
    eprintln!("skipping: this case needs a unix directory symlink");
}

#[cfg(unix)]
#[test]
fn symlink_directory_gitignore_is_not_followed() {
    let fx = Fixture::new("symlink-gitignore");
    fx.write(".gitignore", "*.log\n");
    fx.write("real/.gitignore", "*.log\n");
    fx.write("real/a.log", "x");
    fx.write("real/b.txt", "x");
    #[cfg(unix)]
    std::os::unix::fs::symlink(fx.path.join("real"), fx.path.join("link")).unwrap();

    let verdicts = fx.engine_verdicts();
    assert_eq!(verdicts.get("link").map(String::as_str), Some("symlink"));
    assert!(
        verdicts.keys().all(|k| !k.starts_with("link/")),
        "symlink target must not be traversed: {verdicts:?}"
    );
    #[cfg(unix)]
    {
        // Git also refuses to look through a symbolic link for .gitignore.
        // Pin the locale so git's diagnostic is not translated (e.g. Chinese "符号链接").
        let output = Command::new("git")
            .args([
                "-C",
                fx.arg().as_str(),
                "check-ignore",
                "-v",
                "--no-index",
                "link/a.log",
            ])
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .env("GIT_CONFIG_GLOBAL", fx.xdg.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("XDG_CONFIG_HOME", &fx.xdg)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("symbolic link"), "{stderr}");
    }
}

/// Probe whether `dir` sits on a case-sensitive filesystem. Creates one file
/// and checks whether a differently-cased name resolves to the same file; on
/// case-insensitive filesystems (macOS default APFS) both names collide. A
/// failed probe conservatively reports "sensitive" so the caller still runs.
fn filesystem_is_case_sensitive(dir: &std::path::Path) -> bool {
    let probe = dir.join(".c2p-case-probe");
    let _ = fs::remove_file(&probe);
    if fs::write(&probe, b"x").is_err() {
        return true;
    }
    let insensitive = dir.join(".C2P-CASE-PROBE").exists();
    let _ = fs::remove_file(&probe);
    !insensitive
}

#[test]
fn matching_is_case_sensitive_without_short_path_folding() {
    let fx = Fixture::new("case-sensitive");
    // On a case-insensitive filesystem the four names collapse into two real
    // files, and git itself folds case there (core.ignoreCase=true), so the
    // engine-vs-git comparison this test pins has no meaningful premise.
    if !filesystem_is_case_sensitive(&fx.path) {
        eprintln!(
            "skipping: filesystem is case-insensitive; git check-ignore folds case there too"
        );
        return;
    }
    fx.write(".gitignore", "*.LOG\nCASE.TXT\n");
    fx.write("a.LOG", "x");
    fx.write("a.log", "x");
    fx.write("Case.TXT", "x");
    fx.write("CASE.TXT", "x");
    let paths = ["a.LOG", "a.log", "Case.TXT", "CASE.TXT"];
    assert_matches_git(&fx, &paths);
    let actual = fx.engine_ignored(&paths);
    assert_eq!(actual, HashSet::from(["a.LOG".into(), "CASE.TXT".into()]));
}

#[test]
fn global_core_excludesfile_is_not_read() {
    let fx = Fixture::new("global-excludes");
    let global_excludes = fx.xdg.join("global-exclude");
    fs::write(&global_excludes, "*.global\n").unwrap();
    let gitconfig = fx.xdg.join("gitconfig");
    // Windows CI rejects the backslashed value outright ("fatal: bad config
    // line 2"); forward slashes resolve on every platform, and the engine
    // deliberately never reads this file, so only git's view changes.
    let excludes_path = global_excludes.to_string_lossy().replace('\\', "/");
    fs::write(
        &gitconfig,
        format!("[core]\n\texcludesfile = {}\n", excludes_path),
    )
    .unwrap();
    fx.write("a.global", "x");
    let paths = ["a.global"];
    // Git honors core.excludesFile; the engine deliberately does not.
    assert!(fx.git_ignored(&paths).contains("a.global"));
    assert!(fx.engine_ignored(&paths).is_empty());
}

#[test]
fn index_tracking_state_is_not_inferred() {
    let fx = Fixture::new("tracked-file");
    fx.write(".gitignore", "*.tracked\n");
    fx.write("a.tracked", "x");
    Command::new("git")
        .args(["add", "-f", "a.tracked"])
        .current_dir(&fx.path)
        .env("GIT_CONFIG_GLOBAL", fx.xdg.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("XDG_CONFIG_HOME", &fx.xdg)
        .status()
        .unwrap();
    let paths = ["a.tracked"];
    // Plain `git check-ignore` skips tracked files; `--no-index` is the oracle
    // for untracked-file ignore semantics, which is all this tool promises.
    let git = Command::new("git")
        .args(["-C", fx.arg().as_str(), "check-ignore", "-v", "a.tracked"])
        .env("GIT_CONFIG_GLOBAL", fx.xdg.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("XDG_CONFIG_HOME", &fx.xdg)
        .output()
        .unwrap();
    assert!(matches!(git.status.code(), Some(0 | 1)));
    assert!(git.stdout.is_empty(), "git ignores tracked files: {git:?}");
    assert_eq!(
        fx.engine_ignored(&paths),
        HashSet::from(["a.tracked".to_string()])
    );
}

#[test]
fn info_exclude_is_lower_precedence_than_gitignore() {
    let fx = Fixture::new("info-exclude-precedence");
    fx.write(".gitignore", "*.log\n!keep.log\n");
    fs::write(fx.path.join(".git/info/exclude"), "*.tmp\n!a.log\n").unwrap();
    fx.write("a.log", "x");
    fx.write("keep.log", "x");
    fx.write("b.tmp", "x");
    let paths = ["a.log", "keep.log", "b.tmp"];
    assert_matches_git(&fx, &paths);
    let verdicts = fx.engine_verdicts();
    assert_eq!(
        verdicts.get("b.tmp").map(String::as_str),
        Some(".git/info/exclude")
    );
    // `!a.log` in info/exclude cannot override `.gitignore`'s `*.log`.
    assert_eq!(
        verdicts.get("a.log").map(String::as_str),
        Some(".gitignore")
    );
}
