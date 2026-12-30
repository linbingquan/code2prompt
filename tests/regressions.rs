use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    path: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "code2prompt-regression-{}-{id}",
            std::process::id()
        ));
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
fn single_invalid_utf8_byte_does_not_mark_large_text_as_binary() {
    let fx = Fixture::new();
    let mut data = b"Title: caf\xe9\n".to_vec();
    data.extend_from_slice(b"This is a normal text line.\n".repeat(2000).as_slice());
    fx.write("latin1.txt", &data);
    fx.write(
        "clean.txt",
        [
            b"Title: cafe\n".as_slice(),
            &b"This is a normal text line.\n".repeat(2000),
        ]
        .concat(),
    );
    let path = fx.arg();

    let dry = run(&[&path, "--dry-run"]);
    assert!(dry.status.success());
    let report = stderr(&dry);
    assert!(report.contains("include  latin1.txt"), "{report}");
    assert!(!report.contains("skip  latin1.txt  binary"), "{report}");

    let real = run(&[&path]);
    assert!(real.status.success());
    assert!(stdout(&real).contains("`latin1.txt`:"));
    assert!(!stderr(&real).contains("binary"));
}

#[test]
fn exclude_trailing_slash_directory_pattern() {
    let fx = Fixture::new();
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("src/deep/lib.rs", "pub fn f() {}\n");
    fx.write("docs/guide.md", "# Guide\n");
    let path = fx.arg();

    let out = run(&[&path, "-e", "src/", "--dry-run"]);
    assert!(out.status.success());
    let report = stderr(&out);
    assert!(report.contains("include  docs/guide.md"), "{report}");
    assert!(!report.contains("src/main.rs"), "{report}");
    assert!(!report.contains("src/deep/lib.rs"), "{report}");
}

#[test]
fn leading_and_redundant_slash_patterns_are_normalized() {
    let fx = Fixture::new();
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("src/deep/lib.rs", "pub fn f() {}\n");
    fx.write("docs/guide.md", "# Guide\n");
    let path = fx.arg();

    for pattern in [
        "/src/main.rs",
        "src//main.rs",
        "src/./main.rs",
        "./src/main.rs",
    ] {
        let out = run(&[&path, "-i", pattern, "--dry-run"]);
        assert!(out.status.success());
        let report = stderr(&out);
        assert!(
            report.contains("include  src/main.rs")
                && !report.contains("include  src/deep/lib.rs")
                && !report.contains("include  docs/guide.md"),
            "-i {pattern}: {report}"
        );
    }

    let out = run(&[&path, "-i", "/src/", "--dry-run"]);
    assert!(out.status.success());
    let report = stderr(&out);
    assert!(
        report.contains("include  src/main.rs") && report.contains("include  src/deep/lib.rs"),
        "-i /src/: {report}"
    );
    assert!(!report.contains("include  docs/guide.md"), "{report}");

    let out = run(&[&path, "-e", "/src/main.rs", "--dry-run"]);
    assert!(out.status.success());
    let report = stderr(&out);
    assert!(
        !report.contains("include  src/main.rs"),
        "-e /src/main.rs: {report}"
    );
    assert!(report.contains("include  src/deep/lib.rs"), "{report}");
}

fn git(args: &[&str], dir: &std::path::Path) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

fn estimated_tokens(output: &Output) -> Option<u64> {
    stderr(output).lines().find_map(|line| {
        line.strip_prefix("Estimated tokens: ~")
            .and_then(|n| n.parse().ok())
    })
}

#[test]
fn dry_run_estimate_matches_real_run_with_backticks_in_staged_diff() {
    let fx = Fixture::new();
    git(&["init", "-q"], &fx.path);
    fx.write("base.txt", "v1\n");
    git(&["add", "base.txt"], &fx.path);
    git(
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "init",
        ],
        &fx.path,
    );
    fx.write("md.md", "line\n```\ncode\n```\n");
    git(&["add", "md.md"], &fx.path);
    git(
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "md",
        ],
        &fx.path,
    );
    fx.write("md.md", "line\n```\ncode\n```\nchanged\n");
    git(&["add", "md.md"], &fx.path);

    let path = fx.arg();
    let dry = run(&[&path, "--staged", "--dry-run"]);
    let real = run(&[&path, "--staged"]);
    assert!(dry.status.success() && real.status.success());
    assert_eq!(
        estimated_tokens(&dry),
        estimated_tokens(&real),
        "dry: {} | real: {}",
        stderr(&dry),
        stderr(&real)
    );
}

#[test]
fn output_file_succeeds_when_clipboard_tool_is_unavailable() {
    let fx = Fixture::new();
    fx.write("a.txt", "hello\n");
    let path = fx.arg();
    let out_file = fx.path.join("prompt.md");
    let out_arg = out_file.to_string_lossy().into_owned();

    // Disable clipboard probing deterministically on every platform. Clearing
    // PATH is not sufficient on Windows: clip.exe is resolved from System32
    // even when PATH contains no clipboard tools.
    let out = Command::new(env!("CARGO_BIN_EXE_code2prompt"))
        .args([&path, "-O", &out_arg, "-c"])
        .env("CODE2PROMPT_NO_CLIPBOARD", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "written output should not be a failure: {}",
        stderr(&out)
    );
    assert!(out_file.exists());
    assert!(fs::read_to_string(&out_file).unwrap().contains("`a.txt`:"));
    assert!(
        stderr(&out).contains("prompt was written to"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn clipboard_only_fails_when_disabled_by_env() {
    let fx = Fixture::new();
    fx.write("a.txt", "hello\n");
    let path = fx.arg();
    let out = Command::new(env!("CARGO_BIN_EXE_code2prompt"))
        .args([&path, "-c"])
        .env("CODE2PROMPT_NO_CLIPBOARD", "1")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(stdout(&out).is_empty());
    assert!(
        stderr(&out).contains("no clipboard tool available"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn help_and_version_take_precedence_over_argument_errors() {
    let out = run(&["--help", "-i"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("Usage: code2prompt"));

    let out = run(&["-i", "--help"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("Usage: code2prompt"));

    let out = run(&["--version", "--unknown"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains(concat!("code2prompt ", env!("CARGO_PKG_VERSION"))));

    // After `--`, -h is a PATH, not a help request.
    let out = run(&["--", "-h"]);
    assert!(!out.status.success());
    assert!(!stdout(&out).contains("Usage: code2prompt"));
}

#[test]
fn dry_run_skip_alignment_uses_character_count() {
    let fx = Fixture::new();
    fx.write("中文目录/文件.txt", "hello\n");
    fx.write("a.txt", "hello\n");
    let path = fx.arg();

    let out = run(&[&path, "-e", "中文目录/**", "--dry-run"]);
    assert!(out.status.success());
    let report = stderr(&out);
    assert!(
        report.contains("  skip  中文目录/  -e (中文目录/**)"),
        "{report}"
    );
}

#[test]
fn escaped_trailing_slash_in_gitignore_does_not_ignore_directory() {
    let fx = Fixture::new();
    git(&["init", "-q"], &fx.path);
    fx.write(".gitignore", "foo\\/\n");
    fx.write("foo/x.txt", "hello\n");
    if Command::new("git")
        .args(["check-ignore", "-q", "foo/x.txt"])
        .current_dir(&fx.path)
        .status()
        .unwrap()
        .success()
    {
        // git itself ignores this path; skip the parity assertion.
        return;
    }

    let path = fx.arg();
    let out = run(&[&path, "--dry-run"]);
    assert!(out.status.success());
    assert!(
        stderr(&out).contains("include  foo/x.txt"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn include_pattern_matching_nested_directory_descends_into_it() {
    let fx = Fixture::new();
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("src/deep/lib.rs", "pub fn f() {}\n");
    fx.write("docs/v1/a.md", "# A\n");
    fx.write("target/debug/a.o", "built\n");
    let path = fx.arg();

    for (pattern, expected) in [
        ("src/deep", "src/deep/lib.rs"),
        ("src/deep/", "src/deep/lib.rs"),
        ("docs/v1", "docs/v1/a.md"),
        ("target/debug", "target/debug/a.o"),
        ("target/debug/", "target/debug/a.o"),
    ] {
        let out = run(&[&path, "-i", pattern, "--dry-run"]);
        assert!(out.status.success(), "-i {pattern}: {}", stderr(&out));
        let report = stderr(&out);
        assert!(
            report.contains(&format!("  include  {expected}")),
            "-i {pattern}: {report}"
        );
        assert!(
            !report.contains("include  src/main.rs"),
            "-i {pattern}: {report}"
        );
    }

    // -i must override the build-dir skip for a named build subdirectory.
    let out = run(&[&path, "-i", "target/debug", "--dry-run"]);
    assert!(
        !stderr(&out).contains("skip  target/debug/  build-dir"),
        "{}",
        stderr(&out)
    );

    let real = run(&[&path, "-i", "target/debug"]);
    assert!(real.status.success());
    assert!(stdout(&real).contains("`target/debug/a.o`:"));
}

#[test]
fn wildcard_directory_include_patterns_reach_nested_files() {
    let fx = Fixture::new();
    fx.write("docs/readme.md", "# root\n");
    fx.write("docs/v1/a.md", "# A\n");
    fx.write("docs/v1/nested/deep.md", "# Deep\n");
    fx.write("docs/v2/b.md", "# B\n");
    fx.write("src/a.rs", "aaa\n");
    fx.write("src/sub/b.rs", "bbb\n");
    fx.write("src/sub/deep/c.rs", "ccc\n");
    let path = fx.arg();

    for (pattern, expected, unexpected) in [
        ("docs/v*", "docs/v1/a.md", "docs/readme.md"),
        ("docs/v*/*", "docs/v2/b.md", "docs/readme.md"),
        ("src/*", "src/sub/b.rs", "docs/v1/a.md"),
        ("src/*/b.rs", "src/sub/b.rs", "src/sub/deep/c.rs"),
        ("docs/v1", "docs/v1/a.md", "docs/readme.md"),
    ] {
        let out = run(&[&path, "-i", pattern, "--dry-run"]);
        assert!(out.status.success(), "-i {pattern}: {}", stderr(&out));
        let report = stderr(&out);
        assert!(
            report.contains(&format!("  include  {expected}")),
            "-i {pattern}: {report}"
        );
        assert!(
            !report.contains(&format!("  include  {unexpected}")),
            "-i {pattern}: {report}"
        );
        let real = run(&[&path, "-i", pattern]);
        assert!(real.status.success());
        assert!(stdout(&real).contains(&format!("`{expected}`:")));
    }

    let out = run(&[&path, "-i", "docs/v1", "--dry-run"]);
    assert!(out.status.success());
    assert!(stderr(&out).contains("  include  docs/v1/nested/deep.md"));
}

#[test]
fn shebang_language_survives_utf8_character_crossing_512_byte_boundary() {
    let fx = Fixture::new();
    let mut data = b"#!/usr/bin/env python3\n".to_vec();
    data.extend_from_slice(&b"a".repeat(510 - 22));
    data.extend_from_slice("中\nprint(1)\n".as_bytes());
    fx.write("script", &data);
    let path = fx.arg();

    let out = run(&[&path]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("```python\n#!/usr/bin/env python3"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn dry_run_reports_specific_skip_reasons_with_include_pattern() {
    let fx = Fixture::new();
    fx.write("visible.rs", "fn main() {}\n");
    fx.write(".hidden/a.txt", "hidden\n");
    fx.write("node_modules/b.txt", "dep\n");
    fx.write(".gitignore", "*.log\n");
    fx.write("debug.log", "log\n");
    let path = fx.arg();

    let out = run(&[&path, "-i", "*.rs", "--dry-run"]);
    assert!(out.status.success());
    let report = stderr(&out);
    assert!(report.contains("hidden"), "{report}");
    assert!(report.contains("build-dir"), "{report}");
    assert!(report.contains(".gitignore"), "{report}");
    assert!(
        !report.contains("Summary: 1 included, 4 skipped (4 -i)"),
        "{report}"
    );
}
