//! End-to-end coverage for the home-directory masking behind `--absolute-paths`.
//!
//! Why this file exists: `render::tilde_display` is unit-tested against a
//! fabricated `/home/alice`, and `absolute_paths_prefix_tree_and_headers` uses
//! `absolute_root()`'s own return value as its expected string, so neither pins
//! the part that actually picks the home directory out of `HOME`/`USERPROFILE`
//! and canonicalizes both sides. These tests drive the real binary with a
//! pinned fake home, so a regression in that wiring cannot be mirrored into
//! the expectation and stay green.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Directory layout under `<temp>/code2prompt-masking-<case>-<pid>-<n>`:
/// `fakehome/` always exists and is what the CLI sees as HOME; `proj/` is the
/// scanned project, placed inside HOME for the masked case and as a sibling of
/// HOME for the unmasked case.
struct Fixture {
    base: PathBuf,
    fakehome: PathBuf,
    project: PathBuf,
}

impl Fixture {
    fn new(case: &str, project_under_home: bool) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "code2prompt-masking-{}-{}-{}",
            case,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&base);
        let fakehome = base.join("fakehome");
        fs::create_dir_all(&fakehome).unwrap();
        let project = if project_under_home {
            fakehome.join("proj")
        } else {
            base.join("proj")
        };
        fs::create_dir_all(project.join("src")).unwrap();
        fs::write(project.join("src/a.rs"), "fn main() {}\n").unwrap();
        Self {
            base,
            fakehome,
            project,
        }
    }

    /// The value handed to the CLI as HOME. Canonicalized so the fixture and
    /// the home directory reach the binary already resolved, the same way
    /// Windows short names and symlinked temp dirs would be.
    fn home_arg(&self) -> String {
        std::fs::canonicalize(&self.fakehome)
            .unwrap_or_else(|_| self.fakehome.clone())
            .to_string_lossy()
            .into_owned()
    }

    /// The project path is passed un-canonicalized on purpose: resolving it is
    /// the production code's job, not the test's.
    fn project_arg(&self) -> String {
        self.project.to_string_lossy().into_owned()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn run(args: &[&str], home: &str) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_code2prompt"))
        .args(args)
        .env("CODE2PROMPT_NO_CLIPBOARD", "1")
        // Pin both spellings of the home directory: HOME on unix, USERPROFILE
        // on Windows. Without this the CI account's real home leaks in and the
        // masking verdict depends on the runner instead of the code.
        .env("HOME", home)
        .env("USERPROFILE", home)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "cli failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Value of the first `<file path="...">` attribute in xml output.
fn xml_file_path(text: &str) -> String {
    let marker = "<file path=\"";
    match text.find(marker) {
        Some(start) => {
            let start = start + marker.len();
            match text[start..].find('"') {
                Some(len) => text[start..start + len].to_string(),
                None => panic!("unterminated file path attribute in:\n{text}"),
            }
        }
        None => panic!("no <file path=\"...\"> entry in:\n{text}"),
    }
}

#[test]
fn project_inside_home_is_masked_and_home_never_leaks() {
    let fx = Fixture::new("under-home", true);
    let project = fx.project_arg();
    let home = fx.home_arg();

    let xml = run(&[&project, "--format", "xml", "--absolute-paths"], &home);
    assert_eq!(xml_file_path(&xml), "~/proj/src/a.rs", "{xml}");

    let md = run(&[&project, "--format", "md", "--absolute-paths"], &home);
    assert!(md.contains("`~/proj/src/a.rs`:"), "{md}");
    // The whole point of masking is that the account directory never reaches
    // the prompt; the fixture home is named so a leak is visible verbatim.
    assert!(
        !md.contains("fakehome"),
        "home path leaked into prompt:\n{md}"
    );
}

#[test]
fn project_outside_home_keeps_its_absolute_prefix() {
    let fx = Fixture::new("outside-home", false);
    let project = fx.project_arg();
    let home = fx.home_arg();

    let xml = run(&[&project, "--format", "xml", "--absolute-paths"], &home);
    let shown = xml_file_path(&xml);
    assert!(
        !shown.starts_with("~/"),
        "masked a path outside HOME: {shown}"
    );
    assert!(
        shown.ends_with("/proj/src/a.rs"),
        "expected an absolute path, got: {shown}"
    );

    let md = run(&[&project, "--format", "md", "--absolute-paths"], &home);
    assert!(!md.contains("`~/"), "masked a path outside HOME:\n{md}");
    assert!(md.contains("proj/src/a.rs"), "file header lost:\n{md}");
}
