//! End-to-end tests for the streaming output pipeline and `--dry-run` scan report.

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
        let path =
            std::env::temp_dir().join(format!("code2prompt-report-{}-{id}", std::process::id()));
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
        .env("CODE2PROMPT_NO_CLIPBOARD", "1")
        .output()
        .unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn report_value(stderr: &str, prefix: &str) -> Option<u64> {
    stderr.lines().find_map(|line| {
        line.strip_prefix(prefix)?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

fn section<'a>(stderr: &'a str, heading: &str) -> Vec<&'a str> {
    let mut lines = stderr.lines().skip_while(|line| *line != heading).skip(1);
    lines
        .by_ref()
        .take_while(|line| line.starts_with("  "))
        .collect()
}

#[test]
fn dry_run_reports_bytes_top_files_and_ignored_directories() {
    let fx = Fixture::new();
    fx.write(".gitignore", "ignored/\n*.log\n");
    fx.write("src/main.rs", "a".repeat(4096));
    fx.write("src/lib.rs", "b".repeat(1024));
    fx.write("README.md", "c".repeat(2048));
    fx.write("ignored/one.txt", "x".repeat(100));
    fx.write("build/gen.o", "x".repeat(100));
    fx.write(".hidden/secret.txt", "x".repeat(100));
    let path = fx.arg();
    let out = run(&[&path, "--dry-run"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let err = stderr(&out);

    assert!(err.contains("Dry run: 3 file(s) included"), "{err}");
    assert_eq!(report_value(&err, "Total source bytes: "), Some(7168));
    assert!(err.contains("in 3 file(s)"), "{err}");
    let estimated =
        report_value(&err, "Estimated prompt bytes: ").expect("estimated prompt bytes missing");
    assert!(estimated > 7168, "{err}");
    let token_lines: Vec<&str> = err
        .lines()
        .filter(|line| line.starts_with("Estimated tokens: ~"))
        .collect();
    assert_eq!(token_lines.len(), 1, "{err}");
    let tokens: u64 = token_lines[0]
        .strip_prefix("Estimated tokens: ~")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(estimated.div_ceil(4), tokens);

    let top_files = section(&err, "Top 3 largest files:");
    assert_eq!(top_files.len(), 3, "{err}");
    assert!(top_files[0].ends_with("src/main.rs"), "{top_files:?}");
    assert!(top_files[1].ends_with("README.md"), "{top_files:?}");
    assert!(top_files[2].ends_with("src/lib.rs"), "{top_files:?}");

    assert!(err.contains("Ignored directories: 3 directory(s)"), "{err}");
    assert!(err.contains("1 .gitignore, 1 build-dir, 1 hidden"), "{err}");
    let top_dirs = section(&err, "Top 3 ignored directories:");
    assert_eq!(top_dirs.len(), 3, "{err}");
    let joined = top_dirs.join("\n");
    assert!(joined.contains("ignored/"), "{joined}");
    assert!(joined.contains("build/"), "{joined}");
    assert!(joined.contains(".hidden/"), "{joined}");
    assert!(joined.contains(".gitignore"), "{joined}");
}

#[test]
fn dry_run_estimates_match_streamed_output_for_all_formats_on_large_tree() {
    let fx = Fixture::new();
    for i in 0..24 {
        fx.write(
            &format!("src/file_{i:02}.txt"),
            format!("{i}:{}", "x".repeat(100 * 1024)),
        );
    }
    let path = fx.arg();
    for format in ["md", "xml", "json"] {
        let dry = run(&[&path, "--format", format, "--dry-run"]);
        assert!(dry.status.success(), "{}", stderr(&dry));
        let err = stderr(&dry);
        assert_eq!(
            report_value(&err, "Total source bytes: "),
            Some(24 * 100 * 1024 + 62)
        );
        let estimated = report_value(&err, "Estimated prompt bytes: ").unwrap();
        assert_eq!(section(&err, "Top 10 largest files:").len(), 10, "{err}");

        let real = run(&[&path, "--format", format]);
        assert!(real.status.success(), "{}", stderr(&real));
        assert_eq!(
            real.stdout.len() as u64,
            estimated,
            "format={format}: streamed bytes must match --dry-run estimate"
        );
    }
}

#[test]
fn dry_run_omits_optional_sections_on_empty_tree() {
    let fx = Fixture::new();
    let path = fx.arg();
    let out = run(&[&path, "--dry-run"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("Dry run: 0 file(s) included"), "{err}");
    assert_eq!(report_value(&err, "Total source bytes: "), Some(0));
    assert!(!err.contains("largest files:"), "{err}");
    assert!(!err.contains("Ignored directories:"), "{err}");
}
