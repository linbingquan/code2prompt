use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    path: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("code2prompt-it-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn write(&self, rel: &str, content: impl AsRef<[u8]>) {
        let full = self.path.join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }

    fn arg(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_code2prompt"))
        .args(args)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn basic_prompt_keeps_stdout_clean() {
    let fx = Fixture::new();
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("docs/guide.md", "# Guide\n");
    let path = fx.arg();
    let out = run(&[&path]);
    assert!(out.status.success());
    let text = stdout(&out);
    let name = fx.path.file_name().unwrap().to_string_lossy();
    assert!(text.contains(&format!("Project Path: {name}")));
    assert!(text.contains("├── docs"));
    assert!(text.contains("└── src"));
    assert!(text.contains("`src/main.rs`:\n\n```rs\nfn main() {}\n\n```"));
    assert!(!text.contains("Estimated tokens"));
    assert!(stderr(&out).contains("Estimated tokens: ~"));
}

#[test]
fn include_exclude_and_globstar() {
    let fx = Fixture::new();
    fx.write("src/a/main.rs", "aaa\n");
    fx.write("src/deep/nested/lib.rs", "bbb\n");
    fx.write("notes.txt", "ccc\n");
    fx.write(".hidden/secret.rs", "ddd\n");
    fx.write("target/gen.rs", "eee\n");
    fx.write(".git/config", "fff\n");
    let path = fx.arg();

    let out = run(&[&path, "-i", "src/**/*.rs"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("```rs\naaa\n\n```"));
    assert!(text.contains("```rs\nbbb\n\n```"));
    assert!(!text.contains("notes.txt"));
    assert!(!text.contains(".git/config"));

    let out = run(&[&path, "-i", "*.rs,*.txt", "-e", "*.txt"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("secret.rs"));
    assert!(text.contains("gen.rs"));
    assert!(!text.contains("ccc"));
    assert!(!text.contains(".git/config"));
}

#[test]
fn gitignore_nested_and_binary_and_shebang() {
    let fx = Fixture::new();
    fx.write(".gitignore", "*.log\n!keep.log\n");
    fx.write("src/.gitignore", "*.tmp\n");
    fx.write("a.log", "ignored\n");
    fx.write("keep.log", "kept\n");
    fx.write("src/a.tmp", "ignored\n");
    fx.write("src/b.rs", "code\n");
    fx.write("bin.dat", [0x00, 0x01, 0x02]);
    fx.write("script", "#!/usr/bin/env python3\nprint(1)\n");
    let path = fx.arg();
    let out = run(&[&path]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(!text.contains("a.log"));
    assert!(text.contains("keep.log"));
    assert!(!text.contains("a.tmp"));
    assert!(text.contains("src/b.rs"));
    assert!(!text.contains("bin.dat"));
    assert!(text.contains("```python\n#!/usr/bin/env python3\nprint(1)\n\n```"));
}

#[test]
fn files_without_extension_or_shebang_default_to_txt_fence() {
    let fx = Fixture::new();
    fx.write("Makefile", "all:\n\techo hi\n");
    fx.write(".env", "K=V\n");
    fx.write("script", "#!/usr/bin/env python3\nprint(1)\n");
    fx.write("a.env", "K=V\n");
    let path = fx.arg();
    let out = run(&[&path, "--hidden"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("`Makefile`:\n\n```txt\n"), "{text}");
    assert!(text.contains("`.env`:\n\n```txt\n"), "{text}");
    assert!(text.contains("`script`:\n\n```python\n"), "{text}");
    assert!(text.contains("`a.env`:\n\n```env\n"), "{text}");
}

#[test]
fn output_file_writes_same_content() {
    let fx = Fixture::new();
    fx.write("a.txt", "hello\n");
    let out_dir = Fixture::new();
    let dest = out_dir.path.join("prompt.md");
    let dest_str = dest.to_string_lossy().into_owned();
    let path = fx.arg();
    let out = run(&[&path, "-O", &dest_str]);
    assert!(out.status.success());
    assert!(stdout(&out).is_empty());
    assert_eq!(fs::read_to_string(&dest).unwrap(), stdout(&run(&[&path])));
}

#[test]
fn staged_diff_and_non_git_error() {
    let fx = Fixture::new();
    fx.write("a.txt", "hello\n");
    let path = fx.arg();
    let out = run(&[&path, "--staged"]);
    if Command::new("git").arg("--version").output().is_ok() {
        assert_eq!(out.status.code(), Some(1));
        assert!(stderr(&out).contains("not inside a git repository"));
    }

    let repo = Fixture::new();
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo.path)
        .status()
        .unwrap();
    if !status.success() {
        return;
    }
    repo.write("a.txt", "hello\n");
    let _ = Command::new("git")
        .args(["add", "a.txt"])
        .current_dir(&repo.path)
        .status();
    let repo_path = repo.arg();
    let out = run(&[&repo_path, "--diff"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("Git Staged:\n\n```diff"));
    assert!(stdout(&out).contains("+hello"));
}

#[test]
fn help_version_and_argument_errors() {
    let help = run(&["--help"]);
    assert!(help.status.success());
    assert!(stdout(&help).contains("Usage: code2prompt"));

    let version = run(&["--version"]);
    assert!(version.status.success());
    assert_eq!(
        stdout(&version).trim(),
        format!("code2prompt {}", env!("CARGO_PKG_VERSION"))
    );

    let missing = run(&["-i"]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(stderr(&missing).contains("Usage: code2prompt"));

    let unknown = run(&["--unknown"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(stderr(&unknown).contains("unknown option"));

    let fx = Fixture::new();
    let path = fx.arg();
    let extra = run(&["--", &path, "extra"]);
    assert_eq!(extra.status.code(), Some(2));
    assert!(stderr(&extra).contains("unexpected argument"));
}

#[test]
fn oversized_file_is_reported_on_stderr() {
    let fx = Fixture::new();
    fx.write("big.txt", vec![b'a'; 8 * 1024 * 1024 + 1]);
    let path = fx.arg();
    let out = run(&[&path]);
    assert!(out.status.success());
    assert!(stderr(&out).contains("warning: skipping 'big.txt'"));
    assert!(!stdout(&out).contains("big.txt"));
}

#[test]
fn absolute_paths_mask_home_and_leave_default_relative() {
    // Pretend the fixture is HOME, so the masked path can be asserted exactly.
    let home = Fixture::new();
    home.write("project/src/main.rs", "fn main() {}\n");
    let home_str = home.arg();
    let project = home.path.join("project");
    let project_str = project.to_string_lossy().into_owned();

    let out = Command::new(env!("CARGO_BIN_EXE_code2prompt"))
        .args([project_str.as_str(), "--absolute-paths"])
        .env("HOME", &home_str)
        .env("USERPROFILE", &home_str)
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("Project Path: project"));
    assert!(text.contains("`~/project/src/main.rs`:\n\n```rs\nfn main() {}\n\n```"));
    assert!(text.contains("project\n└── src\n    └── main.rs"));
    assert!(!text.contains("└── ~"));
    assert!(!text.contains(&home_str));

    let plain = run(&[&project_str]);
    assert!(plain.status.success());
    assert!(stdout(&plain).contains("Project Path: project"));
    assert!(stdout(&plain).contains("`src/main.rs`:\n\n```rs"));
    assert!(stdout(&run(&["--help"])).contains("--absolute-paths"));
}

#[test]
fn clipboard_failure_never_writes_prompt_to_stdout() {
    let fx = Fixture::new();
    fx.write("a.txt", "hello\n");
    let path = fx.arg();
    let out = run(&[&path, "-c"]);
    assert!(stdout(&out).is_empty());
    if !out.status.success() {
        assert!(stderr(&out).contains("clipboard"));
    }
}

#[test]
fn hidden_flag_includes_hidden_files() {
    let fx = Fixture::new();
    fx.write(".hidden/secret.rs", "ddd\n");
    fx.write("visible.rs", "vvv\n");
    let path = fx.arg();
    assert!(!stdout(&run(&[&path])).contains("secret.rs"));
    let out = run(&[&path, "--hidden"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("secret.rs"));
}

#[test]
fn no_ignore_flag_includes_ignored_files() {
    let fx = Fixture::new();
    fx.write(".gitignore", "*.log\n");
    fx.write("a.log", "ignored\n");
    let path = fx.arg();
    assert!(!stdout(&run(&[&path])).contains("a.log"));
    let out = run(&[&path, "--no-ignore"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("a.log"));
}

#[test]
fn long_option_equals_form_and_dot_slash() {
    let fx = Fixture::new();
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("notes.txt", "x\n");
    let path = fx.arg();
    let out = run(&[&path, "--include=./src/*.rs"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("src/main.rs"));
    assert!(!text.contains("notes.txt"));
}

#[test]
fn file_as_path_reports_error_without_duplicate_warnings() {
    let fx = Fixture::new();
    fx.write("a.txt", "hello\n");
    let file = fx.path.join("a.txt");
    let out = run(&[file.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert_eq!(err.matches("cannot read .gitignore").count(), 0, "{err}");
    assert!(err.contains("cannot analyze"), "{err}");
}

#[test]
fn short_option_equals_and_attached_forms_work() {
    let fx = Fixture::new();
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("notes.md", "# Notes\n");
    fx.write("debug.log", "ignore\n");
    let path = fx.arg();
    let out = run(&[&path, "-i=*.rs", "-i*.md", "-e=*.md"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("src/main.rs"));
    assert!(!text.contains("notes.md"));
    assert!(!text.contains("debug.log"));
}

#[test]
fn option_value_that_looks_like_flag_is_rejected() {
    let out = run(&["-i", "-e", "*.tmp"]);
    assert_eq!(out.status.code(), Some(2));
    let text = stderr(&out);
    assert!(text.contains("looks like an option"), "{text}");
    assert!(text.contains("--include=-e"), "{text}");
}

#[test]
fn globstar_include_reaches_hidden_dirs() {
    let fx = Fixture::new();
    fx.write(".github/workflows/ci.yml", "name: CI\n");
    fx.write("src/main.rs", "fn main() {}\n");
    let path = fx.arg();
    let out = run(&[&path, "-i", "**/workflows/*.yml"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("ci.yml"));
    assert!(!text.contains("main.rs"));
}

#[test]
fn clipboard_and_output_file_can_be_combined() {
    let fx = Fixture::new();
    fx.write("a.txt", "hello\n");
    let out_dir = Fixture::new();
    let dest = out_dir.path.join("prompt.md");
    let dest_str = dest.to_string_lossy().into_owned();
    let path = fx.arg();
    let out = run(&[&path, "-c", "-O", &dest_str]);
    // The clipboard may be unavailable in CI; the file must still be written.
    assert!(dest.exists());
    assert_eq!(fs::read_to_string(&dest).unwrap(), stdout(&run(&[&path])));
    assert!(stdout(&out).is_empty());
}

#[test]
fn parent_gitignore_applies_when_path_is_subdirectory() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let fx = Fixture::new();
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&fx.path)
        .status()
        .unwrap();
    if !status.success() {
        return;
    }
    fx.write(
        ".gitignore",
        "*.log\n!keep.log\n/sub/only.tmp\n/root_only.txt\n",
    );
    fx.write("sub/.gitignore", "*.tmp\n");
    fx.write("sub/a.log", "ignored\n");
    fx.write("sub/keep.log", "kept\n");
    fx.write("sub/only.tmp", "ignored\n");
    fx.write("sub/local.tmp", "ignored\n");
    fx.write("sub/root_only.txt", "kept (anchored to repo root)\n");
    fx.write("sub/main.rs", "kept\n");
    let sub = fx.path.join("sub");
    let out = run(&[sub.to_str().unwrap()]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(!text.contains("a.log"));
    assert!(!text.contains("only.tmp"));
    assert!(!text.contains("local.tmp"));
    assert!(text.contains("keep.log"));
    assert!(text.contains("root_only.txt"));
    assert!(text.contains("main.rs"));
}

#[test]
fn gitignore_character_classes_and_globstar_boundaries() {
    let fx = Fixture::new();
    fx.write(".gitignore", "*.[oa]\n[Dd]ist/\na/**/b\n");
    fx.write("main.o", "ignored\n");
    fx.write("main.c", "kept\n");
    fx.write("Dist/x.rs", "ignored\n");
    fx.write("dist/y.rs", "ignored\n");
    fx.write("a/b", "ignored\n");
    fx.write("a/x/b", "ignored\n");
    fx.write("a/xb", "kept\n");
    let path = fx.arg();
    let out = run(&[&path]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(!text.contains("main.o"));
    assert!(text.contains("main.c"));
    assert!(!text.contains("x.rs"));
    assert!(!text.contains("y.rs"));
    assert!(!text.contains("└── b"));
    assert!(text.contains("a/xb"));
}

#[test]
fn gitignore_escapes_and_dir_only_rules() {
    let fx = Fixture::new();
    fx.write(
        ".gitignore",
        r#"\!important.txt
\#hash.txt
cache/
foo/**
"#,
    );
    fx.write("!important.txt", "ignored\n");
    fx.write("#hash.txt", "ignored\n");
    fx.write("cache/a.rs", "ignored\n");
    fx.write("foo/bar.rs", "ignored\n");
    fx.write("ok.rs", "kept\n");
    let path = fx.arg();
    let out = run(&[&path]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(!text.contains("important.txt"));
    assert!(!text.contains("hash.txt"));
    assert!(!text.contains("cache"));
    assert!(!text.contains("bar.rs"));
    assert!(text.contains("ok.rs"));
}

#[test]
fn missing_nested_gitignore_does_not_warn() {
    let fx = Fixture::new();
    fx.write(".gitignore", "*.log\n");
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("docs/guide.md", "# Guide\n");
    fx.write("src/debug.log", "ignored\n");
    let path = fx.arg();
    let out = run(&[&path]);
    assert!(out.status.success());
    assert!(
        !stderr(&out).contains("cannot read .gitignore"),
        "{}",
        stderr(&out)
    );
    assert!(stdout(&out).contains("main.rs"));
    assert!(!stdout(&out).contains("debug.log"));
}

#[test]
fn dry_run_lists_included_files_without_writing_output() {
    let fx = Fixture::new();
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("docs/guide.md", "# Guide\n");
    let dest = fx.path.join("prompt.md");
    let dest_str = dest.to_string_lossy().into_owned();
    let path = fx.arg();
    let out = run(&[&path, "--dry-run", "-O", &dest_str]);
    assert!(out.status.success());
    assert!(stdout(&out).is_empty());
    assert!(!dest.exists());
    let err = stderr(&out);
    assert!(err.contains("Dry run: 2 file(s) included"), "{err}");
    assert!(err.contains("  include  src/main.rs"), "{err}");
    assert!(err.contains("  include  docs/guide.md"), "{err}");
    assert!(err.contains("Estimated tokens: ~"), "{err}");
    assert!(!err.contains("```rs"), "{err}");
}

fn estimated_tokens(stderr: &str) -> Option<u64> {
    stderr.lines().find_map(|line| {
        line.strip_prefix("Estimated tokens: ~")
            .and_then(|n| n.trim().parse().ok())
    })
}

#[test]
fn dry_run_estimate_matches_real_run() {
    let fx = Fixture::new();
    fx.write("a.txt", "hello\n");
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("docs/guide.md", "# Guide");
    let path = fx.arg();

    let dry = run(&[&path, "--dry-run"]);
    assert!(dry.status.success());
    let real = run(&[&path]);
    assert!(real.status.success());
    let dry_est = estimated_tokens(&stderr(&dry)).expect("dry-run estimate missing");
    let real_est = estimated_tokens(&stderr(&real)).expect("real-run estimate missing");
    assert_eq!(dry_est, real_est);

    let dry_abs = run(&[&path, "--dry-run", "--absolute-paths"]);
    let real_abs = run(&[&path, "--absolute-paths"]);
    assert_eq!(
        estimated_tokens(&stderr(&dry_abs)).unwrap(),
        estimated_tokens(&stderr(&real_abs)).unwrap()
    );
}

#[test]
fn dry_run_reports_skip_reasons() {
    let fx = Fixture::new();
    fx.write(".gitignore", "*.log\n!keep.log\nbuild/\n");
    fx.write("docs/.gitignore", "*.tmp\n");
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("src/debug.log", "ignored\n");
    fx.write("docs/a.tmp", "ignored\n");
    fx.write("docs/note.md", "# Note\n");
    fx.write("keep.log", "kept\n");
    fx.write(".env", "SECRET=1\n");
    fx.write("img.bin", b"\0\0\0\0");
    fx.write("big.txt", "x".repeat(9 * 1024 * 1024));
    #[cfg(unix)]
    std::os::unix::fs::symlink("main.rs", fx.path.join("src/link.rs")).unwrap();
    let path = fx.arg();
    let out = run(&[&path, "--dry-run", "-e", "*.md"]);
    assert!(out.status.success());
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(err.contains("  include  keep.log"), "{err}");
    assert!(err.contains("  include  src/main.rs"), "{err}");
    assert!(
        err.contains(".gitignore <root>/.gitignore:1: *.log"),
        "{err}"
    );
    assert!(err.contains(".gitignore docs/.gitignore:1: *.tmp"), "{err}");
    assert!(err.contains("-e (*.md)"), "{err}");
    assert!(err.contains("  skip  .env "), "{err}");
    assert!(err.contains("binary"), "{err}");
    assert!(err.contains(">8 MiB"), "{err}");
    #[cfg(unix)]
    assert!(err.contains("symlink"), "{err}");
    assert!(err.contains("Summary:"), "{err}");
    assert!(err.contains("Estimated tokens: ~"), "{err}");
}

fn git_in(args: &[&str], dir: &std::path::Path) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn git_ok(args: &[&str], dir: &std::path::Path) {
    assert!(git_in(args, dir), "git {args:?} failed");
}

fn two_branch_repo() -> Option<Fixture> {
    if Command::new("git").arg("--version").output().is_err() {
        return None;
    }
    let fx = Fixture::new();
    let commit = &[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "commit",
        "-qm",
    ];
    if !git_in(&["init", "-q"], &fx.path) {
        return None;
    }
    fx.write("a.txt", "base\n");
    git_ok(&["add", "a.txt"], &fx.path);
    let mut args = commit.to_vec();
    args.push("base");
    git_ok(&args, &fx.path);
    let base_branch = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .current_dir(&fx.path)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    git_ok(&["checkout", "-q", "-b", "dev"], &fx.path);
    fx.write("a.txt", "dev\n");
    fx.write("b.txt", "hello\n");
    git_ok(&["add", "a.txt", "b.txt"], &fx.path);
    let mut args = commit.to_vec();
    args.push("dev");
    git_ok(&args, &fx.path);
    git_ok(&["checkout", "-q", &base_branch], &fx.path);
    git_ok(&["branch", "-q", "-m", "main"], &fx.path);
    Some(fx)
}

#[test]
fn git_diff_branch_forms_are_equivalent() {
    let Some(fx) = two_branch_repo() else {
        return;
    };
    let path = fx.arg();
    let forms: Vec<Vec<&str>> = vec![
        vec![path.as_str(), "--git-diff-branch", "main..dev"],
        vec![path.as_str(), "--git-diff-branch=main..dev"],
        vec![path.as_str(), "--git-diff-branch", "main", "dev"],
    ];
    let text = stdout(&run(&forms[0]));
    assert!(
        text.contains("Git Diff between Branches (main..dev):\n\n```diff"),
        "{text}"
    );
    assert!(text.contains("+dev"), "{text}");
    assert!(text.contains("+hello"), "{text}");
    assert!(!text.contains("Git Staged:"), "{text}");
    for argv in &forms[..3] {
        assert_eq!(stdout(&run(argv)), text, "{argv:?}");
    }
    // PATH before the option or after '--'.
    assert_eq!(
        stdout(&run(&[
            "--git-diff-branch",
            "main",
            "dev",
            "--",
            path.as_str()
        ])),
        text
    );
}

#[test]
fn git_diff_branch_dry_run_and_errors() {
    let Some(fx) = two_branch_repo() else {
        return;
    };
    let path = fx.arg();
    let dry = run(&[&path, "--git-diff-branch", "main", "dev", "--dry-run"]);
    assert!(dry.status.success());
    assert!(stdout(&dry).is_empty());
    assert!(
        stderr(&dry).contains("Branch diff (main..dev): included"),
        "{}",
        stderr(&dry)
    );
    assert_eq!(
        estimated_tokens(&stderr(&dry)),
        estimated_tokens(&stderr(&run(&[&path, "--git-diff-branch", "main..dev"])))
    );

    let empty = run(&[&path, "--git-diff-branch", "main..main", "--dry-run"]);
    assert!(empty.status.success());
    let empty_err = stderr(&empty);
    assert!(empty_err.contains("Summary:"), "{empty_err}");
    assert!(
        !empty_err.contains("Branch diff (main..main)"),
        "{empty_err}"
    );

    let missing = run(&[&path, "--git-diff-branch", "main", "missing-branch"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(
        stderr(&missing).contains("git diff main..missing-branch failed"),
        "{}",
        stderr(&missing)
    );

    let injection = run(&[&path, "--git-diff-branch=--output=/tmp/pwned..dev"]);
    assert_eq!(injection.status.code(), Some(2));
    assert!(stderr(&injection).contains("invalid revision"));
}

#[test]
fn git_log_branch_forms_are_equivalent() {
    let Some(fx) = two_branch_repo() else {
        return;
    };
    // Give main a commit of its own so `git log main dev` (union) would
    // wrongly include it, while `main..dev` must not.
    fx.write("main_only.txt", "main\n");
    git_ok(&["add", "main_only.txt"], &fx.path);
    git_ok(
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "main-commit",
        ],
        &fx.path,
    );
    let path = fx.arg();
    let forms: Vec<Vec<&str>> = vec![
        vec![path.as_str(), "--git-log-branch", "main..dev"],
        vec![path.as_str(), "--git-log-branch=main..dev"],
        vec![path.as_str(), "--git-log-branch", "main", "dev"],
    ];
    let text = stdout(&run(&forms[0]));
    assert!(
        text.contains("Git Log between Branches (main..dev):\n\n```text\n"),
        "{text}"
    );
    let log_section = text
        .split("Git Log between Branches (main..dev):\n\n```text\n")
        .nth(1)
        .unwrap()
        .split("\n```")
        .next()
        .unwrap();
    assert!(log_section.contains(" dev"), "{log_section}");
    assert!(!log_section.contains("base"), "{log_section}");
    assert!(!log_section.contains("main-commit"), "{log_section}");
    assert!(!text.contains("Git Diff between Branches"), "{text}");
    assert!(!text.contains("Git Staged:"), "{text}");
    for argv in &forms {
        assert_eq!(stdout(&run(argv)), text, "{argv:?}");
    }
    assert_eq!(
        stdout(&run(&[
            "--git-log-branch",
            "main",
            "dev",
            "--",
            path.as_str()
        ])),
        text
    );
}

#[test]
fn git_log_branch_dry_run_and_errors() {
    let Some(fx) = two_branch_repo() else {
        return;
    };
    let path = fx.arg();
    let dry = run(&[&path, "--git-log-branch", "main", "dev", "--dry-run"]);
    assert!(dry.status.success());
    assert!(stdout(&dry).is_empty());
    assert!(!stderr(&dry).contains("Branch diff ("), "{}", stderr(&dry));
    assert_eq!(
        stderr(&dry)
            .matches("Branch log (main..dev): included")
            .count(),
        1,
        "{}",
        stderr(&dry)
    );
    assert_eq!(
        estimated_tokens(&stderr(&dry)),
        estimated_tokens(&stderr(&run(&[&path, "--git-log-branch", "main..dev"])))
    );

    let equals_dry = run(&[&path, "--git-log-branch=main..dev", "--dry-run"]);
    assert!(equals_dry.status.success());
    assert_eq!(stderr(&equals_dry), stderr(&dry));

    let empty = run(&[&path, "--git-log-branch", "main..main", "--dry-run"]);
    assert!(empty.status.success());
    assert!(
        !stderr(&empty).contains("Branch log (main..main)"),
        "{}",
        stderr(&empty)
    );

    let missing = run(&[&path, "--git-log-branch", "main", "missing-branch"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(
        stderr(&missing).contains("git log main..missing-branch failed"),
        "{}",
        stderr(&missing)
    );

    let injection = run(&[&path, "--git-log-branch=--output=/tmp/pwned..dev"]);
    assert_eq!(injection.status.code(), Some(2));
    assert!(stderr(&injection).contains("invalid revision"));

    let plain = Fixture::new();
    plain.write("a.txt", "hello\n");
    let not_git = run(&[
        &plain.arg(),
        "--git-diff-branch",
        "main..dev",
        "--git-log-branch",
        "main..dev",
    ]);
    assert_eq!(not_git.status.code(), Some(1));
    assert_eq!(
        stderr(&not_git)
            .matches("not inside a git repository")
            .count(),
        1,
        "{}",
        stderr(&not_git)
    );
}

#[test]
fn git_not_available_reports_error_once() {
    let Some(fx) = two_branch_repo() else {
        return;
    };
    let path = fx.arg();
    let empty_path = Fixture::new();
    let out = Command::new(env!("CARGO_BIN_EXE_code2prompt"))
        .args([
            &path,
            "--git-diff-branch",
            "main..dev",
            "--git-log-branch",
            "main..dev",
        ])
        .env("PATH", empty_path.arg())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out).matches("git not found in PATH").count(),
        1,
        "{}",
        stderr(&out)
    );
}

#[test]
fn git_diff_and_log_branch_can_be_combined() {
    let Some(fx) = two_branch_repo() else {
        return;
    };
    let path = fx.arg();
    let out = run(&[
        &path,
        "--git-diff-branch",
        "main",
        "dev",
        "--git-log-branch",
        "main",
        "dev",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    let diff_pos = text
        .find("Git Diff between Branches (main..dev):\n\n```diff\n")
        .expect("diff section missing");
    let log_pos = text
        .find("Git Log between Branches (main..dev):\n\n```text\n")
        .expect("log section missing");
    assert!(diff_pos < log_pos, "{text}");
    assert!(text[diff_pos..log_pos].contains("+dev"));
    assert!(text[diff_pos..log_pos].contains("+hello"));
    assert!(text[log_pos..].contains("```text\n"), "{text}");
    assert!(text[log_pos..].contains(" dev\n"), "{text}");

    // The user-facing combination with -c must not be rejected as an argument
    // error; clipboard availability varies across environments.
    let with_clipboard = run(&[
        &path,
        "--git-diff-branch",
        "main",
        "dev",
        "--git-log-branch",
        "main",
        "dev",
        "-c",
    ]);
    assert_ne!(
        with_clipboard.status.code(),
        Some(2),
        "{}",
        stderr(&with_clipboard)
    );
    if with_clipboard.status.success() {
        assert!(stdout(&with_clipboard).is_empty());
    }

    let dry = run(&[
        &path,
        "--git-diff-branch",
        "main",
        "dev",
        "--git-log-branch",
        "main",
        "dev",
        "--dry-run",
    ]);
    assert!(dry.status.success());
    assert!(stdout(&dry).is_empty());
    let err = stderr(&dry);
    assert!(err.contains("Branch diff (main..dev): included"), "{err}");
    assert!(err.contains("Branch log (main..dev): included"), "{err}");
    assert_eq!(estimated_tokens(&err), estimated_tokens(&stderr(&out)));

    // Option order controls section order.
    let reversed = run(&[
        &path,
        "--git-log-branch=main..dev",
        "--git-diff-branch=main..dev",
    ]);
    assert!(reversed.status.success(), "{}", stderr(&reversed));
    let rev_text = stdout(&reversed);
    assert!(
        rev_text
            .find("Git Log between Branches (main..dev):")
            .unwrap()
            < rev_text
                .find("Git Diff between Branches (main..dev):")
                .unwrap()
    );

    fx.write("staged.txt", "staged\n");
    git_ok(&["add", "staged.txt"], &fx.path);
    let staged = run(&[
        &path,
        "--staged",
        "--git-diff-branch",
        "main..dev",
        "--git-log-branch",
        "main..dev",
    ]);
    assert!(staged.status.success(), "{}", stderr(&staged));
    let staged_text = stdout(&staged);
    let p_staged = staged_text.find("Git Staged:").unwrap();
    let p_diff = staged_text
        .find("Git Diff between Branches (main..dev):")
        .unwrap();
    let p_log = staged_text
        .find("Git Log between Branches (main..dev):")
        .unwrap();
    assert!(p_staged < p_diff && p_diff < p_log, "{staged_text}");
}

#[test]
fn duplicate_staged_git_options_are_deduplicated() {
    let Some(fx) = two_branch_repo() else {
        return;
    };
    fx.write("staged.txt", "staged\n");
    git_ok(&["add", "staged.txt"], &fx.path);
    let path = fx.arg();

    let single = run(&[&path, "--staged"]);
    assert!(single.status.success());
    let repeated = run(&[&path, "--staged", "--diff", "--staged"]);
    assert!(repeated.status.success(), "{}", stderr(&repeated));
    assert_eq!(stdout(&repeated), stdout(&single));
    assert_eq!(stdout(&repeated).matches("Git Staged:").count(), 1);

    let dry = run(&[&path, "--staged", "--diff", "--dry-run"]);
    assert!(dry.status.success());
    assert_eq!(stderr(&dry).matches("Staged diff: included").count(), 1);
}

#[test]
fn unstaged_diff_section_is_symmetric_with_staged() {
    let Some(fx) = two_branch_repo() else {
        return;
    };
    let path = fx.arg();

    // No changes: both diff sections are omitted.
    for flag in ["--unstaged", "--staged"] {
        let out = run(&[&path, flag]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(!stdout(&out).contains("Git Unstaged:"));
        assert!(!stdout(&out).contains("Git Staged:"));
    }

    // Stage one change and leave another unstaged, plus an untracked file.
    fx.write("staged.txt", "staged line\n");
    git_ok(&["add", "staged.txt"], &fx.path);
    fx.write("a.txt", "base\nunstaged line\n");
    fx.write("untracked.txt", "untracked line\n");

    let unstaged = run(&[&path, "--unstaged"]);
    assert!(unstaged.status.success(), "{}", stderr(&unstaged));
    let text = stdout(&unstaged);
    assert!(text.contains("Git Unstaged:\n\n```diff\n"), "{text}");
    assert!(text.contains("+unstaged line"), "{text}");
    assert!(!text.contains("+staged line"), "{text}");
    assert!(!text.contains("+untracked line"), "{text}");

    // Repetition is deduplicated.
    let repeated = run(&[&path, "--unstaged", "--unstaged"]);
    assert!(repeated.status.success());
    assert_eq!(stdout(&repeated), text);
    assert_eq!(text.matches("Git Unstaged:").count(), 1);

    // Option order controls section order.
    let combined = run(&[&path, "--unstaged", "--staged"]);
    assert!(combined.status.success(), "{}", stderr(&combined));
    let combined_text = stdout(&combined);
    assert!(
        combined_text.find("Git Unstaged:").unwrap() < combined_text.find("Git Staged:").unwrap(),
        "{combined_text}"
    );
    let reversed = run(&[&path, "--staged", "--unstaged"]);
    assert!(reversed.status.success());
    let reversed_text = stdout(&reversed);
    assert!(
        reversed_text.find("Git Staged:").unwrap() < reversed_text.find("Git Unstaged:").unwrap(),
        "{reversed_text}"
    );

    // Dry run accounts for the section heading and label.
    let dry = run(&[&path, "--unstaged", "--dry-run"]);
    assert!(dry.status.success(), "{}", stderr(&dry));
    let err = stderr(&dry);
    assert_eq!(err.matches("Unstaged diff: included").count(), 1, "{err}");
    assert_eq!(estimated_tokens(&err), estimated_tokens(&stderr(&unstaged)));

    let dry_repeated = run(&[&path, "--unstaged", "--unstaged", "--dry-run"]);
    assert_eq!(
        stderr(&dry_repeated)
            .matches("Unstaged diff: included")
            .count(),
        1
    );
}

#[test]
fn completions_scripts_are_printed_to_stdout() {
    let all_options = [
        "-i",
        "--include",
        "-e",
        "--exclude",
        "-O",
        "--output-file",
        "--instructions",
        "-c",
        "--clipboard",
        "--staged",
        "--diff",
        "--unstaged",
        "--git-diff-branch",
        "--git-log-branch",
        "--only-changed",
        "--hidden",
        "--no-ignore",
        "--absolute-paths",
        "--dry-run",
        "--completions",
        "-h",
        "--help",
        "-V",
        "--version",
    ];
    for shell in ["bash", "zsh", "fish"] {
        for args in [
            vec!["--completions", shell],
            vec![&format!("--completions={shell}")],
        ] {
            let out = run(&args);
            assert!(out.status.success(), "{args:?}: {}", stderr(&out));
            assert!(stderr(&out).is_empty(), "{args:?}: {}", stderr(&out));
            let text = stdout(&out);
            assert!(text.contains("code2prompt"), "{shell}");
            for option in all_options {
                let found = text.contains(option)
                    || (shell == "fish"
                        && (option
                            .strip_prefix("--")
                            .is_some_and(|name| text.contains(&format!("-l {name}")))
                            || option
                                .strip_prefix('-')
                                .is_some_and(|name| text.contains(&format!("-s {name}")))));
                assert!(found, "{shell} is missing {option}");
            }
            for value in ["bash", "zsh", "fish"] {
                assert!(
                    text.contains(value),
                    "{shell} is missing enum value {value}"
                );
            }
            if shell == "bash" {
                assert!(text.contains("bash zsh fish"));
            } else if shell == "zsh" {
                assert!(text.contains("(bash zsh fish)"));
            } else {
                assert!(text.contains("-a 'bash zsh fish'"));
            }
        }
    }

    let invalid = run(&["--completions", "tcsh"]);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(stderr(&invalid).contains("unsupported shell 'tcsh'"));
    assert!(stdout(&invalid).is_empty());

    // The bash script must be syntactically valid when a real bash is available.
    // On Windows `bash.exe` can be the WSL launcher: spawning it succeeds, but
    // running it fails when no WSL distribution is installed.
    let bash_available = matches!(
        Command::new("bash").args(["-n", "-c", "exit 0"]).output(),
        Ok(out) if out.status.success()
    );
    if bash_available {
        let script = stdout(&run(&["--completions", "bash"]));
        let mut child = Command::new("bash")
            .arg("-n")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn bash -n");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn instructions_raw_text_precedes_prompt_and_excludes_itself() {
    let fx = Fixture::new();
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("rules.txt", "Always answer in one paragraph.\n");
    let path = fx.arg();
    let rules = fx.path.join("rules.txt");
    let rules_str = rules.to_string_lossy();

    let out = run(&[&path, "--instructions", &rules_str]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.starts_with("Always answer in one paragraph.\n\nProject Path:"),
        "{text}"
    );
    assert!(text.contains("fn main() {}"));
    assert!(!text.contains("`rules.txt`:"), "{text}");
    assert!(!text.contains("└── rules.txt"), "{text}");
    assert_eq!(text.matches("Always answer in one paragraph.").count(), 1);
    assert!(stderr(&out).contains("excluding instructions file"));

    // Equals form works identically.
    let equals = run(&[&path, &format!("--instructions={rules_str}")]);
    assert!(equals.status.success());
    assert_eq!(stdout(&equals), text);

    // A file outside the scanned directory is not excluded from the body.
    let external = Fixture::new();
    external.write("external.txt", "External rule.\n");
    let external_path = external.path.join("external.txt");
    let outside = run(&[&path, "--instructions", &external_path.to_string_lossy()]);
    assert!(outside.status.success(), "{}", stderr(&outside));
    let text = stdout(&outside);
    assert!(text.starts_with("External rule.\n"));
    assert!(text.contains("`rules.txt`:"));

    // Dry-run accounts for the instructions text.
    let dry = run(&[&path, "--instructions", &rules_str, "--dry-run"]);
    assert!(dry.status.success());
    let err = stderr(&dry);
    assert!(err.contains("Instructions: included"), "{err}");
    assert!(!err.contains("  include  rules.txt"), "{err}");
    let real = run(&[&path, "--instructions", &rules_str]);
    assert_eq!(estimated_tokens(&err), estimated_tokens(&stderr(&real)));

    // Missing file fails with a clear error.
    let missing = run(&[&path, "--instructions", "no-such-file.txt"]);
    assert!(!missing.status.success());
    assert!(
        stderr(&missing).contains("cannot read instructions file 'no-such-file.txt'"),
        "{}",
        stderr(&missing)
    );
    assert!(stdout(&missing).is_empty());
}

#[test]
fn lock_and_minified_files_are_skipped_by_default_and_overridable_with_include() {
    let fx = Fixture::new();
    let skipped = [
        "Cargo.lock",
        "package-lock.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "sub/poetry.lock",
        "assets/app.min.js",
        "assets/style.min.css",
        "sub/index.min.html",
    ];
    for path in skipped {
        fx.write(path, "generated\n");
    }
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("src/app.js", "console.log(1);\n");
    let path = fx.arg();

    let out = run(&[&path]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("fn main() {}"));
    assert!(text.contains("console.log(1);"));
    for name in skipped {
        assert!(!text.contains(name), "{name} should be skipped");
        assert!(!text.contains("generated\n"), "content of {name} leaked");
    }

    let dry = run(&[&path, "--dry-run"]);
    assert!(dry.status.success());
    let err = stderr(&dry);
    assert!(err.contains("8 lock/minified"), "{err}");
    for name in skipped {
        assert!(
            err.lines().any(|line| {
                line.starts_with("  skip  ")
                    && line.split_whitespace().nth(1) == Some(name)
                    && line.contains("lock/minified")
            }),
            "{err}"
        );
    }

    // Explicit -i overrides the default skip.
    let include = run(&[&path, "-i", "Cargo.lock,*.min.{js,css}"]);
    assert!(include.status.success(), "{}", stderr(&include));
    let text = stdout(&include);
    assert!(text.contains("`Cargo.lock`:"));
    assert!(text.contains("`assets/app.min.js`:"));
    assert!(text.contains("`assets/style.min.css`:"));
    assert!(!text.contains("`package-lock.json`:"));

    // -e still wins over -i.
    let excluded = run(&[&path, "-i", "Cargo.lock", "-e", "Cargo.lock"]);
    assert!(excluded.status.success());
    assert!(!stdout(&excluded).contains("`Cargo.lock`:"));
}

#[test]
fn unstaged_diff_in_non_git_directory_fails() {
    let fx = Fixture::new();
    fx.write("a.txt", "hello\n");
    let out = run(&[&fx.arg(), "--unstaged"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("is not inside a git repository"),
        "{}",
        stderr(&out)
    );
}

#[cfg(unix)]
#[test]
fn output_and_clipboard_print_estimate_once() {
    use std::os::unix::fs::PermissionsExt;

    let fx = Fixture::new();
    fx.write("a.txt", "hello\n");
    let bin = Fixture::new();
    let script = bin.path.join("xclip");
    fs::write(&script, "#!/bin/sh\ncat >/dev/null\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let out_dir = Fixture::new();
    let dest = out_dir.path.join("prompt.md");
    let path_var = format!(
        "{}:{}",
        bin.path.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = Command::new(env!("CARGO_BIN_EXE_code2prompt"))
        .args([&fx.arg(), "-O", dest.to_str().unwrap(), "-c"])
        .env("PATH", &path_var)
        .env("DISPLAY", ":0")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stderr(&out).matches("Estimated tokens:").count(), 1);
}

#[cfg(unix)]
#[test]
fn non_utf8_skip_path_does_not_inherit_previous_entry() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let fx = Fixture::new();
    for i in 0..5 {
        fx.write(&format!("f{i}.txt"), "x\n");
    }
    let bad_path = fx.path.join(OsStr::from_bytes(b"bad\xffname.txt"));
    // APFS/HFS+ rejects invalid UTF-8 filenames with EILSEQ (92), so this
    // fixture cannot be created on macOS; skip where the OS disallows it.
    if fs::write(&bad_path, b"bad\n").is_err() {
        return;
    }
    let path = fx.arg();

    let dry = run(&[&path, "--dry-run"]);
    assert!(dry.status.success());
    let err = stderr(&dry);
    assert!(err.contains("  skip  <non-UTF-8>  non-UTF-8 name"), "{err}");
    assert!(!err.contains("/<non-UTF-8>"), "{err}");

    let real = run(&[&path]);
    assert!(real.status.success());
    assert!(
        stderr(&real).contains("non-UTF-8 name '<non-UTF-8>'"),
        "{}",
        stderr(&real)
    );
}

#[test]
fn dry_run_reports_ancestor_gitignore_sources() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let fx = Fixture::new();
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&fx.path)
        .status()
        .unwrap();
    if !status.success() {
        return;
    }
    fx.write(".gitignore", "*.root\n");
    fx.write("sub/.gitignore", "*.sub\n");
    fx.write("sub/deep/.gitignore", "*.deep\n");
    fx.write("sub/deep/a.root", "x\n");
    fx.write("sub/deep/b.sub", "x\n");
    fx.write("sub/deep/c.deep", "x\n");
    fx.write("sub/deep/ok.txt", "ok\n");
    let sub = fx.path.join("sub/deep");
    let out = run(&[sub.to_str().unwrap(), "--hidden", "--dry-run"]);
    assert!(out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains(".gitignore <root>/.gitignore:1: *.deep"),
        "{err}"
    );
    assert!(err.contains(".gitignore ../.gitignore:1: *.sub"), "{err}");
    assert!(
        err.contains(".gitignore ../../.gitignore:1: *.root"),
        "{err}"
    );
}

#[cfg(unix)]
#[test]
fn newline_in_filename_is_escaped_in_output() {
    let fx = Fixture::new();
    fx.write("line1\nline2.txt", "hello\n");
    fx.write("normal.txt", "world\n");
    let path = fx.arg();

    let out = run(&[&path]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("line1\\nline2.txt"), "{text}");
    assert!(
        text.contains("`line1\\nline2.txt`:\n\n```txt\nhello\n\n```"),
        "{text}"
    );
    assert!(!text.contains("line1\nline2.txt"));

    let dry = run(&[&path, "--dry-run"]);
    assert_eq!(
        estimated_tokens(&stderr(&dry)),
        estimated_tokens(&stderr(&out))
    );
}

#[test]
fn output_file_inside_tree_never_overwrites_or_contains_itself() {
    let fx = Fixture::new();
    fx.write("main.rs", "IMPORTANT SOURCE\n");
    let path = fx.arg();

    let dest = fx.path.join("main.rs");
    let out = run(&[&path, "-O", dest.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(fs::read_to_string(&dest).unwrap(), "IMPORTANT SOURCE\n");
    assert!(stderr(&out).contains("would overwrite"));

    let prompt = fx.path.join("prompt.md");
    let first = run(&[&path, "-O", prompt.to_str().unwrap()]);
    assert!(first.status.success(), "{}", stderr(&first));
    let first_content = fs::read_to_string(&prompt).unwrap();
    assert!(!first_content.contains("`prompt.md`:"));

    let second = run(&[&path, "-O", prompt.to_str().unwrap()]);
    assert!(second.status.success(), "{}", stderr(&second));
    assert_eq!(fs::read_to_string(&prompt).unwrap(), first_content);
}

#[test]
fn prompt_like_source_file_is_not_overwritten() {
    let fx = Fixture::new();
    let root = fx.path.file_name().unwrap().to_string_lossy().into_owned();
    let header = format!("Project Path: {root}\n\nSource Tree:\n\n```txt\n{root}\n");
    let source = format!("{header}important notes\n");
    fx.write("notes.md", &source);
    fx.write("header.md", "Project Path: anything\n");
    let path = fx.arg();

    for name in ["notes.md", "header.md"] {
        let dest = fx.path.join(name);
        let out = run(&[&path, "-O", dest.to_str().unwrap()]);
        assert_eq!(out.status.code(), Some(1), "{name}: {}", stderr(&out));
        assert!(stderr(&out).contains("would overwrite"));
    }
    assert_eq!(
        fs::read_to_string(fx.path.join("notes.md")).unwrap(),
        source
    );
    assert_eq!(
        fs::read_to_string(fx.path.join("header.md")).unwrap(),
        "Project Path: anything\n"
    );
}

#[test]
fn output_file_with_instructions_recognizes_previous_prompt() {
    let fx = Fixture::new();
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("rules.txt", "Be concise.\n");
    let path = fx.arg();
    let instructions = fx.path.join("rules.txt");
    let dest = fx.path.join("out.md");

    let first = run(&[
        &path,
        "-O",
        dest.to_str().unwrap(),
        "--instructions",
        instructions.to_str().unwrap(),
    ]);
    assert!(first.status.success(), "{}", stderr(&first));
    let content = fs::read_to_string(&dest).unwrap();
    assert!(content.starts_with("Be concise.\n\nProject Path:"));
    assert!(!content.contains("`out.md`:"));

    let second = run(&[
        &path,
        "-O",
        dest.to_str().unwrap(),
        "--instructions",
        instructions.to_str().unwrap(),
    ]);
    assert!(second.status.success(), "{}", stderr(&second));
    assert_eq!(fs::read_to_string(&dest).unwrap(), content);
}

#[test]
fn output_file_recognizes_previous_no_files_prompt() {
    let Some(repo) = only_changed_repo() else {
        return;
    };
    let path = repo.arg();

    let dest = repo.path.join("out.md");
    let dest_arg = dest.to_string_lossy().into_owned();
    let first = run(&[&path, "--no-files", "--staged", "-O", &dest_arg]);
    assert!(first.status.success(), "{}", stderr(&first));
    let no_tree = fs::read_to_string(&dest).unwrap();
    assert!(no_tree.starts_with("Project Path:"));
    assert!(no_tree.contains("Git Staged:"));
    assert!(!no_tree.contains("Source Tree:"));

    let second = run(&[&path, "--staged", "-O", &dest_arg]);
    assert!(second.status.success(), "{}", stderr(&second));
    let with_tree = fs::read_to_string(&dest).unwrap();
    assert!(with_tree.contains("Source Tree:"));
    assert!(!with_tree.contains("`out.md`:"));

    repo.write("rules.txt", "Review carefully.\n");
    let rules = repo.path.join("rules.txt");
    let rules_arg = rules.to_string_lossy().into_owned();
    let instr_dest = repo.path.join("instructions-only.md");
    let instr_arg = instr_dest.to_string_lossy().into_owned();
    let first = run(&[
        &path,
        "--no-files",
        "--instructions",
        &rules_arg,
        "-O",
        &instr_arg,
    ]);
    assert!(first.status.success(), "{}", stderr(&first));
    let no_tree_instr = fs::read_to_string(&instr_dest).unwrap();
    assert!(no_tree_instr.starts_with("Review carefully.\n\nProject Path:"));
    assert!(!no_tree_instr.contains("Source Tree:"));

    let second = run(&[&path, "--instructions", &rules_arg, "-O", &instr_arg]);
    assert!(second.status.success(), "{}", stderr(&second));
    let content = fs::read_to_string(&instr_dest).unwrap();
    assert!(content.contains("Source Tree:"));
    assert!(!content.contains("`instructions-only.md`:"));
}

#[test]
fn trailing_globstar_include_keeps_subdirectories() {
    let fx = Fixture::new();
    fx.write("src/a.rs", "aaa\n");
    fx.write("src/nested/b.rs", "bbb\n");
    fx.write("src/nested/deep/c.rs", "ccc\n");
    fx.write(".github/workflows/ci.yml", "name: CI\n");
    fx.write("other.txt", "ddd\n");
    let path = fx.arg();

    let out = run(&[&path, "-i", "src/**"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("src/a.rs"));
    assert!(text.contains("src/nested/b.rs"));
    assert!(text.contains("src/nested/deep/c.rs"));
    assert!(!text.contains("other.txt"));

    let out = run(&[&path, "-i", ".github/**"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("ci.yml"));
    assert!(!stdout(&out).contains("src/a.rs"));
}

#[test]
fn binary_nul_after_8kib_is_skipped() {
    let fx = Fixture::new();
    let mut data = vec![b'a'; 8192 + 32];
    data[8192] = 0;
    fx.write("late-nul.bin", &data);
    fx.write("plain.txt", "hello\n");
    let path = fx.arg();

    let dry = run(&[&path, "--dry-run"]);
    assert!(dry.status.success());
    assert!(
        stderr(&dry).contains("  skip  late-nul.bin  binary"),
        "{}",
        stderr(&dry)
    );

    let out = run(&[&path]);
    assert!(out.status.success());
    assert!(!out.stdout.contains(&0));
    assert!(stdout(&out).contains("plain.txt"));
    assert!(!stdout(&out).contains("late-nul.bin"));
}

#[test]
fn brace_expansion_in_cli_patterns_only() {
    let fx = Fixture::new();
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("Cargo.toml", "[package]\n");
    fx.write("docs/guide.md", "# Guide\n");
    fx.write("README.txt", "text\n");
    fx.write("src/a/x.tmp", "a\n");
    fx.write("src/b/c/y.tmp", "c\n");
    fx.write("src/b/d/z.tmp", "d\n");
    fx.write("src/b/e/keep.tmp", "keep\n");
    // Literal braces in a file name must be matchable with \{ and \}.
    fx.write("{a,b}", "literal\n");
    // A gitignore rule with braces must stay literal, not expand.
    fx.write(".gitignore", "*.{rs,toml}\n");
    let path = fx.arg();

    // Brace-aware comma splitting keeps *.{rs,toml} as one pattern.
    let out = run(&[&path, "--no-ignore", "-i", "*.{rs,toml},*.md"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("main.rs"));
    assert!(text.contains("Cargo.toml"));
    assert!(text.contains("guide.md"));
    assert!(!text.contains("README.txt"));

    // Nested expansion with -e.
    let out = run(&[&path, "--no-ignore", "-e", "src/{a,b/{c,d}}/*.tmp"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(!text.contains("x.tmp"));
    assert!(!text.contains("y.tmp"));
    assert!(!text.contains("z.tmp"));
    assert!(text.contains("keep.tmp"));

    // Escaped braces match the literal file name.
    let out = run(&[&path, "--no-ignore", "-i", r"\{a,b\}"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("literal\n"));
    assert!(!stdout(&out).contains("main.rs"));

    // .gitignore rules do not expand braces.
    let dry = run(&[&path, "--dry-run"]);
    assert!(dry.status.success());
    let err = stderr(&dry);
    assert!(err.contains("  include  src/main.rs"), "{err}");
    assert!(err.contains("  include  Cargo.toml"), "{err}");
}

fn only_changed_repo() -> Option<Fixture> {
    if Command::new("git").arg("--version").output().is_err() {
        return None;
    }
    let fx = Fixture::new();
    let commit = &[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "commit",
        "-qm",
    ];
    if !git_in(&["init", "-q", "-b", "main"], &fx.path) {
        return None;
    }
    fx.write("keep.txt", "keep\n");
    fx.write("sub/keep_sub.txt", "keep sub\n");
    fx.write("staged_base.txt", "staged base\n");
    fx.write("unstaged_base.txt", "unstaged base\n");
    fx.write("branch_base.txt", "branch base\n");
    fx.write("branch_two.txt", "branch two base\n");
    git_ok(&["add", "."], &fx.path);
    let mut args = commit.to_vec();
    args.push("base");
    git_ok(&args, &fx.path);

    git_ok(&["checkout", "-q", "-b", "dev"], &fx.path);
    fx.write("branch_base.txt", "branch changed\n");
    fx.write("branch_two.txt", "branch two changed\n");
    git_ok(&["add", "."], &fx.path);
    let mut args = commit.to_vec();
    args.push("dev");
    git_ok(&args, &fx.path);

    git_ok(&["checkout", "-q", "main"], &fx.path);
    fx.write("staged.txt", "staged new\n");
    fx.write("staged_base.txt", "staged modified\n");
    git_ok(&["add", "staged.txt", "staged_base.txt"], &fx.path);
    fx.write("unstaged_base.txt", "unstaged modified\n");
    fx.write("untracked.txt", "untracked\n");
    Some(fx)
}

fn tree_names(text: &str) -> Vec<String> {
    let marker = "Source Tree:\n\n```txt\n";
    let start = text.find(marker).unwrap() + marker.len();
    let end = text[start..].find("\n```\n\n").unwrap() + start;
    text[start..end]
        .lines()
        .skip(1) // project root line
        .filter_map(|line| line.rsplit_once("── ").map(|(_, name)| name.to_string()))
        .collect()
}

fn assert_files_in_prompt(text: &str, present: &[&str], absent: &[&str]) {
    let names = tree_names(text);
    for path in present {
        assert!(
            text.contains(&format!("`{path}`:\n\n```")),
            "missing file body for {path} in:\n{text}"
        );
        let name = path.rsplit('/').next().unwrap();
        assert!(
            names.iter().any(|entry| entry == name),
            "missing source tree entry for {path} in: {names:?}"
        );
    }
    for path in absent {
        assert!(
            !text.contains(&format!("`{path}`:\n\n```")),
            "unexpected file body for {path} in:\n{text}"
        );
        let name = path.rsplit('/').next().unwrap();
        assert!(
            !names.iter().any(|entry| entry == name),
            "unexpected source tree entry for {path} in: {names:?}"
        );
    }
}

#[test]
fn only_changed_with_staged_limits_files_to_staged_diff() {
    let Some(fx) = only_changed_repo() else {
        return;
    };
    let path = fx.arg();
    for argv in [
        vec![path.as_str(), "--only-changed", "--staged"],
        vec![path.as_str(), "--only-changed", "--diff"],
        vec!["--only-changed", "--staged", "--", path.as_str()],
    ] {
        let out = run(&argv);
        assert!(out.status.success(), "{argv:?}: {}", stderr(&out));
        let text = stdout(&out);
        assert!(text.contains("Git Staged:\n\n```diff"), "{text}");
        assert_files_in_prompt(
            &text,
            &["staged.txt", "staged_base.txt"],
            &[
                "keep.txt",
                "sub/keep_sub.txt",
                "unstaged_base.txt",
                "untracked.txt",
                "branch_base.txt",
                "branch_two.txt",
            ],
        );
    }
}

#[test]
fn only_changed_with_unstaged_limits_files_to_unstaged_diff() {
    let Some(fx) = only_changed_repo() else {
        return;
    };
    let path = fx.arg();
    let out = run(&[&path, "--only-changed", "--unstaged"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("Git Unstaged:\n\n```diff"), "{text}");
    assert_files_in_prompt(
        &text,
        &["unstaged_base.txt"],
        &[
            "keep.txt",
            "sub/keep_sub.txt",
            "staged.txt",
            "staged_base.txt",
            "untracked.txt",
            "branch_base.txt",
            "branch_two.txt",
        ],
    );
}

#[test]
fn only_changed_with_git_diff_branch_limits_files_to_branch_diff() {
    let Some(fx) = only_changed_repo() else {
        return;
    };
    let path = fx.arg();
    for argv in [
        vec![
            path.as_str(),
            "--only-changed",
            "--git-diff-branch",
            "main..dev",
        ],
        vec![
            path.as_str(),
            "--only-changed",
            "--git-diff-branch=main..dev",
        ],
        vec![
            path.as_str(),
            "--only-changed",
            "--git-diff-branch",
            "main",
            "dev",
        ],
    ] {
        let out = run(&argv);
        assert!(out.status.success(), "{argv:?}: {}", stderr(&out));
        let text = stdout(&out);
        assert!(
            text.contains("Git Diff between Branches (main..dev):\n\n```diff"),
            "{text}"
        );
        assert_files_in_prompt(
            &text,
            &["branch_base.txt", "branch_two.txt"],
            &[
                "keep.txt",
                "sub/keep_sub.txt",
                "staged.txt",
                "staged_base.txt",
                "unstaged_base.txt",
                "untracked.txt",
            ],
        );
    }
}

#[test]
fn only_changed_unions_multiple_diff_sections() {
    let Some(fx) = only_changed_repo() else {
        return;
    };
    let path = fx.arg();
    let out = run(&[&path, "--only-changed", "--staged", "--unstaged"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("Git Staged:"));
    assert!(text.contains("Git Unstaged:"));
    assert_files_in_prompt(
        &text,
        &["staged.txt", "staged_base.txt", "unstaged_base.txt"],
        &[
            "keep.txt",
            "sub/keep_sub.txt",
            "untracked.txt",
            "branch_two.txt",
        ],
    );

    let out = run(&[
        &path,
        "--only-changed",
        "--staged",
        "--git-diff-branch=main..dev",
        "--git-log-branch=main..dev",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("Git Staged:"));
    assert!(text.contains("Git Diff between Branches (main..dev):"));
    assert!(text.contains("Git Log between Branches (main..dev):"));
    assert_files_in_prompt(
        &text,
        &[
            "staged.txt",
            "staged_base.txt",
            "branch_base.txt",
            "branch_two.txt",
        ],
        &[
            "keep.txt",
            "sub/keep_sub.txt",
            "unstaged_base.txt",
            "untracked.txt",
        ],
    );
}

#[test]
fn only_changed_errors_when_no_files_changed() {
    let Some(fx) = two_branch_repo() else {
        return;
    };
    let path = fx.arg();
    for argv in [
        vec![path.as_str(), "--only-changed", "--staged"],
        vec![path.as_str(), "--only-changed", "--unstaged"],
        vec![
            path.as_str(),
            "--only-changed",
            "--git-diff-branch",
            "main..main",
        ],
        vec![
            path.as_str(),
            "--only-changed",
            "--staged",
            "--unstaged",
            "--dry-run",
        ],
    ] {
        let out = run(&argv);
        assert_eq!(out.status.code(), Some(1), "{argv:?}");
        assert!(stdout(&out).is_empty(), "{argv:?}");
        let err = stderr(&out);
        assert!(err.contains("--only-changed"), "{argv:?}: {err}");
        assert!(err.contains("at least one changed file"), "{argv:?}: {err}");
    }
}

#[test]
fn only_changed_alone_or_with_log_only_errors() {
    for argv in [
        vec!["--only-changed"],
        vec!["--only-changed", "--git-log-branch=main..dev"],
        vec!["--only-changed", "--hidden"],
    ] {
        let out = run(&argv);
        assert_eq!(out.status.code(), Some(2), "{argv:?}");
        assert!(stdout(&out).is_empty(), "{argv:?}");
        assert!(
            stderr(&out)
                .contains("--only-changed requires --staged, --unstaged or --git-diff-branch"),
            "{argv:?}: {}",
            stderr(&out)
        );
    }
    let help = run(&["--only-changed", "--help"]);
    assert!(help.status.success());
    assert!(stdout(&help).contains("--only-changed"));
}

#[test]
fn only_changed_dry_run_and_subdirectory_path() {
    let Some(fx) = only_changed_repo() else {
        return;
    };
    let path = fx.arg();
    let dry = run(&[&path, "--only-changed", "--staged", "--dry-run"]);
    assert!(dry.status.success(), "{}", stderr(&dry));
    assert!(stdout(&dry).is_empty());
    let err = stderr(&dry);
    assert!(err.contains("  include  staged.txt"), "{err}");
    assert!(err.contains("  include  staged_base.txt"), "{err}");
    assert!(err.contains("not in git diff"), "{err}");
    assert!(err.contains("unchanged"), "{err}");
    assert_eq!(
        estimated_tokens(&err),
        estimated_tokens(&stderr(&run(&[&path, "--only-changed", "--staged"])))
    );

    // With PATH inside a subdirectory, git diff paths are relative to PATH.
    fx.write("sub/staged_sub.txt", "sub staged\n");
    git_ok(&["add", "sub/staged_sub.txt"], &fx.path);
    let sub = fx.path.join("sub").to_string_lossy().into_owned();
    let out = run(&[&sub, "--only-changed", "--staged"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_files_in_prompt(
        &stdout(&out),
        &["staged_sub.txt"],
        &["keep_sub.txt", "staged.txt", "staged_base.txt", "keep.txt"],
    );
}

#[test]
fn only_changed_respects_include_exclude_and_reports_non_git_error() {
    let fx = Fixture::new();
    let bad = run(&[&fx.arg(), "--only-changed", "--staged"]);
    assert_eq!(bad.status.code(), Some(1));
    assert!(stdout(&bad).is_empty());
    assert!(stderr(&bad).contains("not inside a git repository"));

    let Some(repo) = only_changed_repo() else {
        return;
    };
    let path = repo.arg();
    let excluded = run(&[&path, "--only-changed", "--staged", "-e", "staged.txt"]);
    assert!(excluded.status.success(), "{}", stderr(&excluded));
    assert_files_in_prompt(
        &stdout(&excluded),
        &["staged_base.txt"],
        &["staged.txt", "keep.txt", "unstaged_base.txt"],
    );

    let included = run(&[&path, "--only-changed", "--staged", "-i", "staged.txt"]);
    assert!(included.status.success(), "{}", stderr(&included));
    assert_files_in_prompt(
        &stdout(&included),
        &["staged.txt"],
        &["staged_base.txt", "keep.txt", "unstaged_base.txt"],
    );
}

#[test]
fn no_files_emits_only_git_sections() {
    let Some(repo) = only_changed_repo() else {
        return;
    };
    let path = repo.arg();
    let out = run(&[&path, "--no-files", "--staged"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    let name = repo.path.file_name().unwrap().to_string_lossy();
    assert!(text.starts_with(&format!("Project Path: {name}\n\nGit Staged:\n\n")));
    assert!(!text.contains("Source Tree:"));
    assert!(!text.contains("`keep.txt`:"));
    assert!(!text.contains("`staged.txt`:"));
    assert!(text.contains("staged new"));
    assert!(!stderr(&out).contains("skip  "));

    let dry = run(&[&path, "--no-files", "--staged", "--dry-run"]);
    assert!(dry.status.success(), "{}", stderr(&dry));
    let err = stderr(&dry);
    assert!(err.contains("Summary: 0 included, 0 skipped"), "{err}");
    assert!(err.contains("Staged diff: included"), "{err}");
    let estimated: usize = err
        .lines()
        .find_map(|line| line.strip_prefix("Estimated prompt bytes: "))
        .and_then(|rest| rest.split(' ').next())
        .and_then(|num| num.parse().ok())
        .unwrap();
    assert_eq!(text.len(), estimated);

    repo.write("rules.txt", "Review carefully.\n");
    let rules = repo.path.join("rules.txt").to_string_lossy().into_owned();
    let combined = run(&[
        &path,
        "--no-files",
        "--staged",
        "--unstaged",
        "--instructions",
        &rules,
    ]);
    assert!(combined.status.success(), "{}", stderr(&combined));
    let combined_text = stdout(&combined);
    assert!(combined_text.starts_with("Review carefully.\n\nProject Path:"));
    assert!(combined_text.contains("Git Staged:"));
    assert!(combined_text.contains("Git Unstaged:"));
    assert!(!combined_text.contains("Source Tree:"));
}

#[test]
fn no_files_requires_content_source() {
    let fx = Fixture::new();
    let path = fx.arg();
    let bare = run(&[&path, "--no-files"]);
    assert_eq!(bare.status.code(), Some(2));
    assert!(stderr(&bare).contains("--no-files requires"));
    assert!(stdout(&bare).is_empty());

    let conflict = run(&[&path, "--no-files", "--only-changed", "--staged"]);
    assert_eq!(conflict.status.code(), Some(2));
    assert!(stderr(&conflict).contains("cannot be combined"));
    assert!(stdout(&conflict).is_empty());
}

#[test]
fn no_files_still_requires_a_directory_path() {
    let fx = Fixture::new();
    fx.write("rules.txt", "Be concise.\n");
    let rules = fx.path.join("rules.txt");
    let rules_arg = rules.to_string_lossy().into_owned();

    let file_arg = rules.to_string_lossy().into_owned();
    let out = run(&[&file_arg, "--no-files", "--instructions", &rules_arg]);
    assert_eq!(out.status.code(), Some(1));
    assert!(!stderr(&out).is_empty());
    assert!(stderr(&out).contains("cannot analyze"));
    assert!(stdout(&out).is_empty());

    let missing = fx.path.join("missing");
    let missing_arg = missing.to_string_lossy().into_owned();
    let out = run(&[&missing_arg, "--no-files", "--instructions", &rules_arg]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("cannot analyze"));
    assert!(stdout(&out).is_empty());
}

#[test]
fn no_files_does_not_emit_exclusion_warnings() {
    let Some(repo) = only_changed_repo() else {
        return;
    };
    let path = repo.arg();
    repo.write("rules.txt", "Review carefully.\n");
    let rules = repo.path.join("rules.txt");
    let rules_arg = rules.to_string_lossy().into_owned();
    let dest = repo.path.join("out.md");
    let dest_arg = dest.to_string_lossy().into_owned();

    for _ in 0..2 {
        let out = run(&[
            &path,
            "--no-files",
            "--staged",
            "--instructions",
            &rules_arg,
            "-O",
            &dest_arg,
        ]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(!stderr(&out).contains("warning:"), "{}", stderr(&out));
    }
    assert!(dest.exists());
}

#[test]
fn empty_prompt_warns_without_failing() {
    let fx = Fixture::new();
    fx.write("src/main.rs", "fn main() {}\n");
    let path = fx.arg();

    let empty = run(&[&path, "-i", "none.md"]);
    assert!(empty.status.success());
    assert!(stdout(&empty).contains("Project Path:"));
    assert!(stderr(&empty).contains("prompt contains no source files"));
    assert!(stderr(&empty).contains("Estimated tokens:"));

    let empty_dir = Fixture::new();
    let bare = run(&[&empty_dir.arg()]);
    assert!(bare.status.success());
    assert!(stderr(&bare).contains("prompt contains no source files"));

    let dry = run(&[&path, "-i", "none.md", "--dry-run"]);
    assert!(dry.status.success());
    assert!(!stderr(&dry).contains("prompt contains no source files"));

    let instructions = fx.path.join("rules.txt");
    fs::write(&instructions, "Be concise.\n").unwrap();
    let rules = instructions.to_string_lossy().into_owned();
    let with_instructions = run(&[&path, "-i", "none.md", "--instructions", &rules]);
    assert!(with_instructions.status.success());
    assert!(!stderr(&with_instructions).contains("prompt contains no source files"));

    let Some(repo) = only_changed_repo() else {
        return;
    };
    let repo_path = repo.arg();
    for args in [
        vec!["-i", "none.md", "--staged"],
        vec!["--no-files", "--staged"],
    ] {
        let out = run(&[&[repo_path.as_str()], args.as_slice()].concat());
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(
            !stderr(&out).contains("prompt contains no source files"),
            "{args:?}: {}",
            stderr(&out)
        );
    }
}
