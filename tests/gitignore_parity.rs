//! Code-generated fixture corpus comparing the simplified `.gitignore` engine
//! against `git check-ignore` path by path, restricted to the syntax declared as
//! supported in `docs/gitignore.md`. Skipped automatically when git is absent.
//!
//! The corpus is built in a fresh temp directory at test time from the static
//! `CORPUS` table below, so nothing needs to be checked into the repository
//! (previously `tests/fixtures/gitignore/`, which also required `git add -f`
//! for files matched by the fixture's own ignore rules).

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// (relative path, content) of every corpus file. `paths.txt` entries are
/// exactly the keys of this table.
const CORPUS: &[(&str, &str)] = &[
    ("!bang.txt", "fixture\n"),
    ("#hash.txt", "fixture\n"),
    (
        ".gitignore",
        "# comment line\n*.log\n!keep.log\n/root-only.txt\nbuild/\n/docs/draft/\n**/generated/*.tmp\nsrc/[ab].txt\nsrc/[!a-z].dat\nsrc/[^0-9].bin\n?ingle.txt\n\\!bang.txt\n\\#hash.txt\ntrailing-space.txt   \n*.crlf\n*.conf\n",
    ),
    (".hidden/.secret.log", "fixture\n"),
    (".hidden/plain.txt", "fixture\n"),
    ("build/out.bin", "fixture\n"),
    ("docs/.gitignore", "*.md\n!README.md\n!draft/keep.md\n"),
    ("docs/README.md", "fixture\n"),
    ("docs/draft/keep.md", "fixture\n"),
    ("docs/draft/secret.md", "fixture\n"),
    ("docs/guide.md", "fixture\n"),
    ("double.txt", "fixture\n"),
    ("generated/deep/z.tmp", "fixture\n"),
    ("generated/x.tmp", "fixture\n"),
    ("info-keep.log", "not re-included\n"),
    ("info-only.tmp", "excluded by info/exclude\n"),
    ("keep.log", "fixture\n"),
    ("main.log", "fixture\n"),
    ("notes.crlf", "fixture\n"),
    (
        "paths.txt",
        "!bang.txt\nbuild/out.bin\ndocs/draft/keep.md\ndocs/draft/secret.md\ndocs/.gitignore\ndocs/guide.md\ndocs/README.md\ndouble.txt\ngenerated/deep/z.tmp\ngenerated/x.tmp\n.gitignore\n#hash.txt\n.hidden/plain.txt\n.hidden/.secret.log\nkeep.log\nmain.log\nnotes.crlf\npaths.txt\nroot-only.txt\nsingle.txt\nsrc/1.bin\nsrc/1.dat\nsrc/a.bin\nsrc/a.log\nsrc/a.txt\nsrc/b.txt\nsrc/generated/y.tmp\nsrc/.gitignore\nsrc/important.tmp\nsrc/x.dat\nsrc/x.tmp\nsub/anchored.txt\nsub/app.log\nsub/.gitignore\nsub/keep.txt\nsub/nested/a/b/deep.txt\nsub/nested/a/deep.txt\nsub/nested/deep.txt\nsub/root-only.txt\ntrailing-space-other.txt\ntrailing-space.txt\ninfo-only.tmp\ninfo-keep.log\nsub/local.conf\nsub/other.conf\n",
    ),
    ("root-only.txt", "fixture\n"),
    ("single.txt", "fixture\n"),
    ("src/.gitignore", "!a.txt\n*.tmp\n!important.tmp\n"),
    ("src/1.bin", "fixture\n"),
    ("src/1.dat", "fixture\n"),
    ("src/a.bin", "fixture\n"),
    ("src/a.log", "fixture\n"),
    ("src/a.txt", "fixture\n"),
    ("src/b.txt", "fixture\n"),
    ("src/generated/y.tmp", "fixture\n"),
    ("src/important.tmp", "fixture\n"),
    ("src/x.dat", "fixture\n"),
    ("src/x.tmp", "fixture\n"),
    (
        "sub/.gitignore",
        "/anchored.txt\nnested/**/deep.txt\n!local.conf\n",
    ),
    ("sub/anchored.txt", "fixture\n"),
    ("sub/app.log", "fixture\n"),
    ("sub/keep.txt", "fixture\n"),
    ("sub/local.conf", "local\n"),
    ("sub/nested/a/b/deep.txt", "fixture\n"),
    ("sub/nested/a/deep.txt", "fixture\n"),
    ("sub/nested/deep.txt", "fixture\n"),
    ("sub/other.conf", "other\n"),
    ("sub/root-only.txt", "fixture\n"),
    ("trailing-space-other.txt", "fixture\n"),
    ("trailing-space.txt", "fixture\n"),
];

/// Materialize `CORPUS` under `root`.
fn build_corpus(root: &Path) {
    for (rel, content) in CORPUS {
        let dest = root.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&dest, content).unwrap();
    }
}

struct Fixture {
    root: PathBuf,
    xdg: PathBuf,
}

impl Fixture {
    fn new() -> Option<Self> {
        if Command::new("git").arg("--version").output().is_err() {
            return None;
        }
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "code2prompt-ignore-parity-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        build_corpus(&root);
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&root)
                .status()
                .ok()?
                .success(),
            "git init failed"
        );
        // Repository-local exclude has lower precedence than every .gitignore.
        fs::create_dir_all(root.join(".git/info")).unwrap();
        fs::write(
            root.join(".git/info/exclude"),
            "info-only.tmp\n!info-keep.log\n",
        )
        .unwrap();
        let xdg = root.join(".xdg-config");
        fs::create_dir_all(&xdg).unwrap();
        Some(Self { root, xdg })
    }

    fn git_check_ignore(&self, base: &Path, paths: &[String]) -> HashSet<String> {
        let mut child = Command::new("git")
            .args([
                "-C",
                base.to_str().unwrap(),
                "-c",
                "core.quotepath=false",
                "check-ignore",
                "-v",
                "--no-index",
                "--stdin",
            ])
            .env("GIT_CONFIG_GLOBAL", self.xdg.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("XDG_CONFIG_HOME", &self.xdg)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(paths.join("\n").as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "git check-ignore failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| {
                // `git check-ignore -v` also reports the last matching rule
                // when it is a negation (`!pattern`), in which case the path
                // is NOT ignored.
                let (meta, path) = line.rsplit_once('\t')?;
                let pattern = meta.rsplit_once(':')?.1;
                (!pattern.starts_with('!')).then(|| path.to_string())
            })
            .collect()
    }

    fn engine_verdict(&self, root: &Path, paths: &[String]) -> (HashSet<String>, HashSet<String>) {
        let includes = paths.join(",");
        let output = Command::new(env!("CARGO_BIN_EXE_code2prompt"))
            .arg(root)
            .args(["--dry-run", "-i", &includes])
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
        let mut ignored_files = HashSet::new();
        let mut ignored_dirs = HashSet::new();
        let mut seen = HashSet::new();
        for line in stderr.lines() {
            let rest = line
                .strip_prefix("  include  ")
                .map(|tail| (true, tail))
                .or_else(|| line.strip_prefix("  skip  ").map(|tail| (false, tail)));
            let Some((included, tail)) = rest else {
                continue;
            };
            let mut tokens = tail.split_whitespace();
            let name = tokens.next().unwrap();
            if name == ".git/" || name.starts_with(".git/") {
                continue;
            }
            if included {
                seen.insert(name.to_string());
                continue;
            }
            let reason = tokens.next().unwrap_or("");
            assert!(
                reason == ".gitignore" || reason == ".git/info/exclude",
                "unexpected non-ignore skip for '{name}': {line}"
            );
            seen.insert(name.to_string());
            if let Some(dir) = name.strip_suffix('/') {
                ignored_dirs.insert(dir.to_string());
            } else {
                ignored_files.insert(name.to_string());
            }
        }
        for path in paths {
            assert!(
                seen.contains(path) || ancestors(path).any(|prefix| ignored_dirs.contains(&prefix)),
                "engine did not report '{path}' in --dry-run:\n{stderr}"
            );
        }
        (ignored_files, ignored_dirs)
    }
}

/// Parent directories of a slash-separated path, excluding the final segment.
fn ancestors(path: &str) -> impl Iterator<Item = String> + '_ {
    let mut parts = path.split('/').peekable();
    let mut acc = String::new();
    std::iter::from_fn(move || {
        let part = parts.next()?;
        parts.peek()?;
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(part);
        Some(acc.clone())
    })
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn corpus_paths() -> Vec<String> {
    CORPUS.iter().map(|(rel, _)| (*rel).to_string()).collect()
}

/// Parse the `## Known Deviations` table of `docs/gitignore.md`. Listed paths
/// are permitted to diverge from the oracle, but must actually do so: the test
/// fails on both unlisted deviations and stale entries.
fn known_deviations() -> HashSet<String> {
    let text = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/gitignore.md"))
        .expect("docs/gitignore.md must exist");
    let mut in_table = false;
    let mut paths = HashSet::new();
    for line in text.lines() {
        if line.starts_with("## Known Deviations") {
            in_table = true;
            continue;
        }
        if in_table && line.starts_with("## ") {
            break;
        }
        if in_table
            && let Some(cells) = line.strip_prefix('|')
            && let Some(first) = cells.split('|').nth(1)
        {
            let cell = first.trim().trim_matches('`');
            if !cell.is_empty() && cell != "Path" && !cell.starts_with('-') {
                paths.insert(cell.to_string());
            }
        }
    }
    paths
}

fn assert_parity(
    fx: &Fixture,
    root: &Path,
    paths: &[String],
    display: &dyn Fn(&str) -> String,
    deviations: &HashSet<String>,
) {
    let expected = fx.git_check_ignore(root, paths);
    let (files, dirs) = fx.engine_verdict(root, paths);
    let mut observed = HashSet::new();
    for path in paths {
        let git_ignored = expected.contains(path);
        let engine_ignored =
            files.contains(path) || ancestors(path).any(|prefix| dirs.contains(&prefix));
        if engine_ignored != git_ignored {
            let name = display(path);
            eprintln!(
                "deviation for '{name}' (git check-ignore vs engine): git={git_ignored}, engine={engine_ignored}"
            );
            assert!(
                deviations.contains(&name),
                "unlisted deviation for '{name}'; record it in docs/gitignore.md if intentional"
            );
            observed.insert(name);
        }
    }
    for path in deviations {
        if paths.iter().any(|p| display(p) == *path) && !observed.contains(path) {
            panic!(
                "stale known deviation '{path}' no longer diverges; remove it from docs/gitignore.md"
            );
        }
    }
}

/// Every path must be relative, unique and non-empty.
#[test]
fn corpus_table_is_well_formed() {
    let mut seen = std::collections::HashSet::new();
    for (rel, _) in CORPUS {
        assert!(
            !rel.is_empty() && !rel.starts_with('/') && !rel.ends_with('/'),
            "bad path '{rel}'"
        );
        assert!(
            rel.split('/').all(|seg| seg != "." && seg != ".."),
            "unsafe path '{rel}'"
        );
        assert!(seen.insert(*rel), "duplicate corpus path '{rel}'");
    }
    assert!(
        seen.contains("paths.txt"),
        "paths.txt must exist in the corpus"
    );
}

#[test]
fn engine_matches_git_check_ignore_on_fixed_corpus() {
    let Some(fx) = Fixture::new() else {
        return;
    };
    let paths = corpus_paths();
    assert_parity(
        &fx,
        &fx.root,
        &paths,
        &|p| p.to_string(),
        &known_deviations(),
    );
}

#[test]
fn engine_matches_git_check_ignore_from_repository_subdirectory() {
    let Some(fx) = Fixture::new() else {
        return;
    };
    let paths: Vec<String> = corpus_paths()
        .into_iter()
        .filter(|p| p.starts_with("sub/"))
        .collect();
    let rel_paths: Vec<String> = paths
        .iter()
        .map(|p| p.strip_prefix("sub/").unwrap().to_string())
        .collect();
    let sub = fx.root.join("sub");
    assert_parity(
        &fx,
        &sub,
        &rel_paths,
        &|p| format!("sub/{p}"),
        &known_deviations(),
    );
}
