//! End-to-end tests for `--format md|xml|json`.

use std::fs;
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
        let path =
            std::env::temp_dir().join(format!("code2prompt-format-{}-{id}", std::process::id()));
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

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn estimated_tokens(text: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        line.strip_prefix("Estimated tokens: ~")?
            .trim()
            .parse()
            .ok()
    })
}

#[test]
fn default_format_is_identical_to_explicit_md() {
    let fx = Fixture::new();
    fx.write("src/main.rs", "fn main() {}\n");
    let path = fx.arg();
    let default = run(&[&path]);
    let explicit = run(&[&path, "--format", "md"]);
    assert!(default.status.success());
    assert!(explicit.status.success());
    assert_eq!(stdout(&default), stdout(&explicit));
    assert!(stdout(&default).contains("`src/main.rs`:\n\n```rs"));
}

#[test]
fn xml_wraps_files_and_escapes_special_characters() {
    let fx = Fixture::new();
    fx.write("rules.txt", "Be concise.\n");
    fx.write("src/a.rs", "let x = \"<tag & 'v'>\";\n");
    fx.write("src/b.rs", "fn main() {}\n");
    let path = fx.arg();
    let rules = fx.path.join("rules.txt").to_string_lossy().into_owned();
    let out = run(&[&path, "--format=xml", "--instructions", &rules]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<project name=\""));
    assert!(text.contains("<instructions>Be concise.\n</instructions>"));
    assert!(
        text.contains(
            "<file path=\"src/a.rs\">let x = &quot;&lt;tag &amp; &apos;v&apos;&gt;&quot;;\n</file>"
        ),
        "{text}"
    );
    assert!(text.contains("<file path=\"src/b.rs\">fn main() {}\n</file>"));
    assert!(text.ends_with("</project>\n"));
    assert!(!text.contains("Source Tree:"));
}

#[test]
fn json_emits_file_array_with_escaped_content() {
    let fx = Fixture::new();
    fx.write("src/a.rs", "let s = \"a\\b\nc\";\n");
    fx.write("src/b.md", "# Hi\n");
    let path = fx.arg();
    let out = run(&[&path, "--format", "json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.starts_with("[\n"));
    assert!(text.ends_with("\n]\n"));
    assert_eq!(text.matches("\"path\":\"").count(), 2);
    assert!(
        text.contains(
            "  {\"path\":\"src/a.rs\",\"language\":\"rs\",\"content\":\"let s = \\\"a\\\\b\\nc\\\";\\n\"}"
        ),
        "{text}"
    );
    assert!(text.contains("\"path\":\"src/b.md\",\"language\":\"md\",\"content\":\"# Hi\\n\""));
}

#[test]
fn xml_and_json_include_instructions_and_git_sections() {
    let fx = Fixture::new();
    fx.write("a.txt", "alpha\n");
    fx.write("rules.txt", "be <short>\n");
    let rules = fx.path.join("rules.txt").to_string_lossy().into_owned();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&fx.path)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .args(["add", "a.txt", "rules.txt"])
            .current_dir(&fx.path)
            .status()
            .unwrap()
            .success()
    );
    fs::write(fx.path.join("a.txt"), "beta\n").unwrap();
    let path = fx.arg();

    let xml = run(&[
        &path,
        "--format",
        "xml",
        "--instructions",
        &rules,
        "--unstaged",
    ]);
    assert!(xml.status.success(), "{}", stderr(&xml));
    let xml_text = stdout(&xml);
    assert!(xml_text.contains("<instructions>be &lt;short&gt;\n</instructions>"));
    assert!(xml_text.contains("<section heading=\"Git Unstaged:\">"));
    assert!(xml_text.contains("+beta"));

    let json = run(&[
        &path,
        "--format",
        "json",
        "--instructions",
        &rules,
        "--unstaged",
    ]);
    assert!(json.status.success(), "{}", stderr(&json));
    let json_text = stdout(&json);
    assert!(json_text.contains("{\"type\":\"instructions\",\"content\":\"be <short>\\n\"}"));
    assert!(
        json_text.contains("{\"type\":\"section\",\"heading\":\"Git Unstaged:\",\"content\":\"")
    );
}

#[test]
fn dry_run_estimate_matches_real_run_for_all_formats() {
    let fx = Fixture::new();
    fx.write("rules.txt", "<be concise>\n");
    fx.write("src/a.rs", "let x = \"<&'>\";\n");
    fx.write("src/b.md", "# Guide\n");
    let rules = fx.path.join("rules.txt").to_string_lossy().into_owned();
    let path = fx.arg();
    for format in ["md", "xml", "json"] {
        for absolute in [false, true] {
            let mut args = vec![
                path.as_str(),
                "--format",
                format,
                "--instructions",
                rules.as_str(),
            ];
            if absolute {
                args.push("--absolute-paths");
            }
            let mut dry_args = args.clone();
            dry_args.push("--dry-run");
            let dry = run(&dry_args);
            let real = run(&args);
            assert!(dry.status.success(), "{}", stderr(&dry));
            assert!(real.status.success(), "{}", stderr(&real));
            assert_eq!(
                estimated_tokens(&stderr(&dry)),
                estimated_tokens(&stderr(&real)),
                "format={format} absolute={absolute}"
            );
            assert_eq!(
                stderr(&dry)
                    .lines()
                    .find(|l| l.starts_with("Estimated tokens: ~")),
                stderr(&real)
                    .lines()
                    .find(|l| l.starts_with("Estimated tokens: ~"))
            );
        }
    }
}

#[test]
fn output_file_self_exclusion_works_for_xml_and_json() {
    let fx = Fixture::new();
    fx.write("src/a.rs", "fn main() {}\n");
    let path = fx.arg();
    for (format, filename) in [("xml", "prompt.xml"), ("json", "prompt.json")] {
        let out_path = fx.path.join(filename);
        let out = out_path.to_string_lossy().into_owned();
        for _ in 0..2 {
            let result = run(&[&path, "--format", format, "-O", &out]);
            assert!(result.status.success(), "{}", stderr(&result));
            let content = fs::read_to_string(&out_path).unwrap();
            assert!(stdout(&result).is_empty());
            assert!(content.contains("src/a.rs"));
            assert!(!content.contains(filename));
        }
    }
}

#[test]
fn invalid_format_is_rejected() {
    let out = run(&["--format", "yaml"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("unsupported format 'yaml'"));
}

#[test]
fn binary_files_are_skipped_in_xml_and_json() {
    let fx = Fixture::new();
    fx.write("a.txt", "hello\n");
    fx.write("b.bin", b"\0\0\0\0");
    let path = fx.arg();
    for format in ["xml", "json"] {
        let out = run(&[&path, "--format", format]);
        assert!(out.status.success());
        let text = stdout(&out);
        assert!(text.contains("a.txt"));
        assert!(!text.contains("b.bin"));
        let dry = run(&[&path, "--format", format, "--dry-run"]);
        assert!(dry.status.success());
        assert!(stderr(&dry).contains("b.bin  binary"), "{}", stderr(&dry));
    }
}

#[test]
fn empty_xml_and_json_are_well_formed() {
    let fx = Fixture::new();
    let path = fx.arg();
    let xml = run(&[&path, "--format", "xml"]);
    assert!(xml.status.success());
    assert!(stdout(&xml).contains("<files>\n  </files>"));
    let json = run(&[&path, "--format", "json"]);
    assert!(json.status.success());
    assert_eq!(stdout(&json), "[\n]\n");
}

#[test]
fn no_files_emits_only_instructions_for_xml_and_json() {
    let fx = Fixture::new();
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write("rules.txt", "Be concise.\n");
    let path = fx.arg();
    let rules = fx.path.join("rules.txt");
    let rules_arg = rules.to_string_lossy().into_owned();
    for format in ["xml", "json"] {
        let out = run(&[
            &path,
            "--no-files",
            "--format",
            format,
            "--instructions",
            &rules_arg,
        ]);
        assert!(out.status.success(), "{format}: {}", stderr(&out));
        let text = stdout(&out);
        assert!(text.contains("Be concise."), "{format}: {text}");
        assert!(!text.contains("main.rs"), "{format}: {text}");
        assert!(!text.contains("fn main()"), "{format}: {text}");
        match format {
            "xml" => assert!(text.contains("  <files>\n  </files>\n"), "{text}"),
            _ => {
                assert!(text.starts_with("[\n"), "{text}");
                assert!(text.contains("\"type\":\"instructions\""), "{text}");
                assert!(!text.contains("\"path\""), "{text}");
            }
        }
    }
}

/// Mirror of the renderer's path display (render::display_path_string): on
/// Windows strip the verbatim `\\?\` prefix and normalize separators to `/`.
fn shown_path(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy();
    let raw: &str = &raw;
    if cfg!(windows) {
        raw.strip_prefix(r"\\?\").unwrap_or(raw).replace('\\', "/")
    } else {
        raw.to_string()
    }
}

#[test]
fn absolute_paths_apply_to_xml_and_json_file_entries() {
    let fx = Fixture::new();
    fx.write("src/a.rs", "fn main() {}\n");
    let path = fx.arg();
    // Mirror render::absolute_root exactly: canonicalize the fixture and the
    // home directory on both sides (resolving 8.3 short names, case and
    // symlink differences that make %TEMP% and %USERPROFILE% look unrelated as
    // raw strings on Windows) and mask a home prefix as `~` even under
    // --absolute-paths, so the shown root is `~/AppData/Local/Temp/...`.
    let abs = std::fs::canonicalize(&fx.path).unwrap_or_else(|_| fx.path.clone());
    let shown_root = match std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .map(|h| std::fs::canonicalize(&h).unwrap_or(h))
        .and_then(|home| abs.strip_prefix(&home).ok())
    {
        Some(rest) => {
            let tail = shown_path(rest);
            if tail.is_empty() {
                "~".to_string()
            } else {
                format!("~/{}", tail.trim_start_matches('/'))
            }
        }
        None => shown_path(&abs),
    };
    for format in ["xml", "json"] {
        let out = run(&[&path, "--format", format, "--absolute-paths"]);
        assert!(out.status.success());
        let text = stdout(&out);
        assert!(text.contains(&format!("{shown_root}/src/a.rs")), "{text}");
        // The default relative form must not leak into xml/json entries.
        assert!(!text.contains("<file path=\"src/a.rs\">"), "{text}");
    }
}

#[test]
fn stdout_is_used_for_completions_without_format_interference() {
    let _ = Stdio::piped();
    let out = run(&["--completions", "bash"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("--format"));
}
