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
    assert_eq!(unknown.status.code(), Some(1));
    assert!(stderr(&unknown).contains("unknown option"));

    let fx = Fixture::new();
    let path = fx.arg();
    let extra = run(&["--", &path, "extra"]);
    assert_eq!(extra.status.code(), Some(1));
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
    assert!(!stdout(&out).contains("big.txt`:\n\n"));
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
        assert!(stderr(&out).contains("no working clipboard tool"));
    }
}
