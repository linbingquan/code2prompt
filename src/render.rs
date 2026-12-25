use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use crate::walker::FileEntry;

pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

pub struct CountingWriter<W> {
    inner: W,
    pub bytes: usize,
}

impl<W> CountingWriter<W> {
    pub fn new(inner: W) -> Self {
        Self { inner, bytes: 0 }
    }
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.bytes += written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct Node<'a> {
    is_dir: bool,
    children: BTreeMap<&'a str, Node<'a>>,
}

impl<'a> Node<'a> {
    fn new(is_dir: bool) -> Self {
        Self {
            is_dir,
            children: BTreeMap::new(),
        }
    }

    fn insert(&mut self, path: &'a str) {
        let mut current = self;
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            let is_dir = parts.peek().is_some();
            current = current
                .children
                .entry(part)
                .or_insert_with(|| Node::new(is_dir));
        }
    }

    fn write_tree(&self, w: &mut (impl Write + ?Sized), prefix: &mut String) -> io::Result<()> {
        let mut children: Vec<_> = self.children.iter().collect();
        children
            .sort_by(|(an, a), (bn, b)| a.is_dir.cmp(&b.is_dir).reverse().then_with(|| an.cmp(bn)));
        for (i, (name, node)) in children.iter().enumerate() {
            let last = i + 1 == children.len();
            let branch = if last { "└── " } else { "├── " };
            writeln!(w, "{prefix}{branch}{name}")?;
            if node.is_dir {
                let saved = prefix.len();
                prefix.push_str(if last { "    " } else { "│   " });
                node.write_tree(w, prefix)?;
                prefix.truncate(saved);
            }
        }
        Ok(())
    }
}

#[optimize(speed)]
pub fn fence_for(content: &[u8]) -> usize {
    let mut longest = 0usize;
    let mut current = 0usize;
    for &byte in content {
        if byte == b'`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    (longest + 1).max(3)
}

fn write_fenced(
    w: &mut (impl Write + ?Sized),
    content: &[u8],
    language: &str,
    show_trailing_newline: bool,
) -> io::Result<()> {
    let fence_len = fence_for(content);
    let owned;
    let fence: &str = if fence_len == 3 {
        "```"
    } else {
        owned = "`".repeat(fence_len);
        &owned
    };
    w.write_all(fence.as_bytes())?;
    w.write_all(language.as_bytes())?;
    w.write_all(b"\n")?;
    w.write_all(content)?;
    // For a file ending with a newline, add one more so the trailing newline
    // stays visible as a blank line instead of being consumed by the fence.
    if show_trailing_newline || !content.ends_with(b"\n") {
        w.write_all(b"\n")?;
    }
    w.write_all(fence.as_bytes())?;
    w.write_all(b"\n")?;
    Ok(())
}

fn read_content(path: &Path, buf: &mut Vec<u8>) -> io::Result<Option<()>> {
    buf.clear();
    let mut file = File::open(path)?;
    io::Read::take(&mut file, MAX_FILE_BYTES + 1).read_to_end(buf)?;
    if buf.len() as u64 > MAX_FILE_BYTES {
        return Ok(None);
    }
    Ok(Some(()))
}

/// Normalize a path to the `/`-separated form used in prompts.
fn display_path_string(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let raw: &str = &raw;
    raw.strip_prefix(r"\\?\").unwrap_or(raw).replace('\\', "/")
}

/// Mask the home directory prefix as `~` so the user name never appears in the prompt.
fn tilde_display(abs: &Path, home: &Path) -> Option<String> {
    let rest = abs.strip_prefix(home).ok()?;
    let tail = display_path_string(rest);
    Some(if tail.is_empty() {
        "~".to_string()
    } else {
        format!("~/{}", tail.trim_start_matches('/'))
    })
}

fn canonical_or_joined(path: &str) -> std::path::PathBuf {
    if let Ok(abs) = std::fs::canonicalize(path) {
        return abs;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    cwd.join(path)
}

/// Absolute root prefix for file headers; the home directory is masked as `~`.
pub fn absolute_root(root_path: &str) -> String {
    let abs = canonical_or_joined(root_path);
    // canonicalize on both sides so symlinked home directories still match.
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .map(|home| std::fs::canonicalize(&home).unwrap_or(home));
    if let Some(home) = home
        && let Some(masked) = tilde_display(&abs, &home)
    {
        return masked;
    }
    display_path_string(&abs)
}

/// Directory name used as the root label of the source tree.
pub fn root_name(root_path: &str) -> String {
    canonical_or_joined(root_path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| root_path.to_string())
}

pub fn render_stream<W: Write + ?Sized, E: Write>(
    root: &Path,
    root_path: &str,
    files: &[FileEntry],
    diff: Option<&str>,
    w: &mut W,
    warn: &mut E,
    absolute_paths: bool,
) -> io::Result<()> {
    // Project Path and the tree root always use the project folder name, as in
    // the upstream tool; --absolute-paths only prefixes file headers.
    let project_name = root_name(root_path);
    let path_prefix = if absolute_paths {
        let mut prefix = absolute_root(root_path);
        if !prefix.ends_with('/') {
            prefix.push('/');
        }
        prefix
    } else {
        String::new()
    };
    let shown_paths: Vec<String> = files
        .iter()
        .map(|file| format!("{path_prefix}{}", file.path))
        .collect();

    writeln!(w, "Project Path: {project_name}\n\nSource Tree:\n\n```txt")?;
    writeln!(w, "{project_name}")?;
    let mut tree = Node::new(true);
    for file in files {
        tree.insert(&file.path);
    }
    let mut prefix = String::new();
    tree.write_tree(w, &mut prefix)?;
    w.write_all(b"```\n\n")?;

    let mut buf = Vec::with_capacity(8192);
    let mut full_path = root.to_path_buf();
    for (file, shown) in files.iter().zip(&shown_paths) {
        full_path.clear();
        full_path.push(root);
        full_path.push(&file.path);
        match read_content(&full_path, &mut buf) {
            Ok(Some(())) => {
                if shown.contains('`') {
                    writeln!(w, "`` {shown} ``:\n")?;
                } else {
                    write!(w, "`{shown}`:\n\n")?;
                }
                write_fenced(w, &buf, file.extension.as_str(), true)?;
                w.write_all(b"\n")?;
            }
            Ok(None) => {
                writeln!(
                    warn,
                    "warning: skipping '{shown}' (exceeds {} MiB)",
                    MAX_FILE_BYTES / (1024 * 1024)
                )?;
            }
            Err(err) => {
                writeln!(warn, "warning: cannot read '{shown}': {err}")?;
            }
        }
    }

    if let Some(diff) = diff
        && !diff.is_empty()
    {
        w.write_all(b"Git Staged:\n\n")?;
        write_fenced(w, diff.as_bytes(), "diff", false)?;
        w.write_all(b"\n")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn render_test_prompt(root: &Path, files: &[FileEntry], diff: Option<&str>) -> String {
        let mut out = Vec::new();
        let mut warn = Vec::new();
        render_stream(root, "/tmp/demo", files, diff, &mut out, &mut warn, false)
            .expect("render fails");
        assert!(warn.is_empty());
        String::from_utf8(out).expect("invalid utf8")
    }

    fn fixture(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("code2prompt-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (path, content) in files {
            let full = dir.join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, content).unwrap();
        }
        dir
    }

    #[test]
    fn render_contains_tree_paths_and_fences() {
        let dir = fixture(
            "basic",
            &[("src/main.rs", "hello"), ("docs/guide.md", "guide")],
        );
        let files = vec![
            FileEntry {
                path: "src/main.rs".into(),
                extension: "rs".into(),
            },
            FileEntry {
                path: "docs/guide.md".into(),
                extension: "md".into(),
            },
        ];
        let prompt = render_test_prompt(&dir, &files, None);
        assert!(prompt.contains("Project Path: demo"));
        assert!(prompt.contains("demo\n├── docs"));
        assert!(prompt.contains("└── src"));
        assert!(prompt.contains("`src/main.rs`:\n\n```rs\nhello\n```"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fence_grows_for_embedded_backticks() {
        let dir = fixture(
            "fences",
            &[
                ("README.md", "text\n```\ncode\n```\nend"),
                ("diff.txt", "````\nmore"),
            ],
        );
        let files = vec![
            FileEntry {
                path: "README.md".into(),
                extension: "md".into(),
            },
            FileEntry {
                path: "diff.txt".into(),
                extension: "txt".into(),
            },
        ];
        let prompt = render_test_prompt(&dir, &files, None);
        assert!(prompt.contains("````md\ntext\n```\ncode\n```\nend\n````"));
        assert!(prompt.contains("`````txt\n````\nmore\n`````"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn render_diff_section_only_when_non_empty() {
        let dir = fixture("diff", &[("a.txt", "x")]);
        let files = vec![FileEntry {
            path: "a.txt".into(),
            extension: "txt".into(),
        }];
        let with_diff = render_test_prompt(&dir, &files, Some("+added line\n"));
        assert!(with_diff.contains("Git Staged:\n\n```diff\n+added line\n```"));
        let no_diff = render_test_prompt(&dir, &files, Some(""));
        assert!(!no_diff.contains("Git Staged:"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn trailing_newline_is_visible_in_fenced_file_block() {
        let dir = fixture("newline", &[("a.txt", "hello\n"), ("b.txt", "hello")]);
        let files = vec![
            FileEntry {
                path: "a.txt".into(),
                extension: "txt".into(),
            },
            FileEntry {
                path: "b.txt".into(),
                extension: "txt".into(),
            },
        ];
        let prompt = render_test_prompt(&dir, &files, None);
        assert!(prompt.contains("`a.txt`:\n\n```txt\nhello\n\n```"));
        assert!(prompt.contains("`b.txt`:\n\n```txt\nhello\n```"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tilde_display_masks_home_directory() {
        let home = Path::new("/home/alice");
        assert_eq!(
            tilde_display(Path::new("/home/alice/project/src/main.rs"), home),
            Some("~/project/src/main.rs".to_string())
        );
        assert_eq!(tilde_display(home, home), Some("~".to_string()));
        assert_eq!(tilde_display(Path::new("/tmp/demo"), home), None);
    }

    #[test]
    fn absolute_paths_prefix_tree_and_headers() {
        let dir = fixture("absolute", &[("src/main.rs", "hello")]);
        let files = vec![FileEntry {
            path: "src/main.rs".into(),
            extension: "rs".into(),
        }];
        let root_str = dir.to_string_lossy().into_owned();
        let mut out = Vec::new();
        let mut warn = Vec::new();
        render_stream(&dir, &root_str, &files, None, &mut out, &mut warn, true)
            .expect("render fails");
        let prompt = String::from_utf8(out).unwrap();
        let shown_root = absolute_root(&root_str);
        assert!(prompt.contains(&format!("Project Path: {}", root_name(&root_str))));
        let header = format!("`{shown_root}/src/main.rs`:\n\n```rs\nhello\n```");
        assert!(prompt.contains(&header));
        assert!(prompt.contains("└── main.rs"));
        // The tree keeps the project-relative shape; no home prefix levels.
        assert!(!prompt.contains("└── ~"));
        assert!(prompt.contains(&format!(
            "{}\n└── src\n    └── main.rs",
            root_name(&root_str)
        )));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn counting_writer_tracks_bytes() {
        let mut writer = CountingWriter::new(Vec::new());
        writer.write_all(b"hello").unwrap();
        assert_eq!(writer.bytes, 5);
        assert_eq!(writer.inner, b"hello");
    }

    #[test]
    fn oversized_file_warns_instead_of_silent_skip() {
        let dir = fixture("large", &[("big.txt", "small")]);
        fs::write(dir.join("big.txt"), vec![b'a'; MAX_FILE_BYTES as usize + 1]).unwrap();
        let files = vec![FileEntry {
            path: "big.txt".into(),
            extension: "txt".into(),
        }];
        let mut out = Vec::new();
        let mut warn = Vec::new();
        render_stream(&dir, ".", &files, None, &mut out, &mut warn, false).unwrap();
        let warning = String::from_utf8(warn).unwrap();
        assert!(warning.contains("warning: skipping 'big.txt'"));
        assert!(!String::from_utf8(out).unwrap().contains("big.txt`:\n\n"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
