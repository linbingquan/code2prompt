//! Prompt rendering (`md` / `xml` / `json`), dry-run size estimates and the
//! format header/signature single source of truth.
//!
//! Owns the per-format header/prefix builders (`md_prompt_prefix`,
//! `xml_prompt_header`, JSON entry constants and `json_prompt_starts_with`)
//! shared by the renderer, the dry-run estimate and the `-O` overwrite guard so
//! all three move in lockstep. Streams through a 64 KiB buffered writer,
//! writing headers and the source tree first and each file body as it is read,
//! so peak memory is O(path count + largest single file). The dry-run estimate
//! replays the same traversal through a counting sink (`write_tree` vs
//! `tree_bytes`) and the same escape-length helpers, so it cannot drift from
//! the real output.
//!
//! Depends on [`crate::binary`], [`crate::cli`], [`crate::escape`],
//! [`crate::reader`] and [`crate::utils`]; never on traversal or filtering.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

use crate::binary::is_binary;
use crate::cli::Format;
use crate::escape::{json_escaped_len, write_json_escaped, write_xml_escaped, xml_escaped_len};
use crate::reader::{FileEntry, MAX_FILE_BYTES};
use crate::utils::fence_for;

#[derive(Debug, Clone, Copy)]
pub struct DiffSection<'a> {
    pub heading: &'a str,
    pub content: &'a str,
    pub language: &'a str,
}

/// A fully materialized diff section: the git output plus the heading, the
/// dry-run label and the fence language chosen for it. Built once per git
/// section in `main.rs`, then borrowed for rendering and the dry-run report.
pub struct ActiveDiff {
    pub content: String,
    pub heading: String,
    pub dry_run_label: String,
    pub language: &'static str,
}

impl ActiveDiff {
    pub(crate) fn section(&self) -> DiffSection<'_> {
        DiffSection {
            heading: &self.heading,
            content: &self.content,
            language: self.language,
        }
    }
}

impl DiffSection<'_> {
    pub fn has_content(&self) -> bool {
        !self.content.is_empty()
    }
}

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

struct Node {
    is_dir: bool,
    children: BTreeMap<String, Node>,
}

impl Node {
    fn new(is_dir: bool) -> Self {
        Self {
            is_dir,
            children: BTreeMap::new(),
        }
    }

    fn insert(&mut self, path: &str) {
        let mut current = self;
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            let is_dir = parts.peek().is_some();
            current = current
                .children
                .entry(part.to_string())
                .or_insert_with(|| Node::new(is_dir));
        }
    }

    fn sorted_children(&self) -> Vec<(&String, &Node)> {
        let mut children: Vec<_> = self.children.iter().collect();
        children
            .sort_by(|(an, a), (bn, b)| a.is_dir.cmp(&b.is_dir).reverse().then_with(|| an.cmp(bn)));
        children
    }

    fn write_tree(&self, w: &mut (impl Write + ?Sized), prefix: &mut String) -> io::Result<()> {
        let children = self.sorted_children();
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

    /// Exact byte length of `write_tree`'s output, computed by replaying the
    /// same writer into a counting sink, so the estimate can never drift from
    /// what rendering actually writes.
    fn tree_bytes(&self, prefix: &str) -> usize {
        let mut sink = CountingWriter::new(std::io::sink());
        let mut prefix = prefix.to_string();
        let _ = self.write_tree(&mut sink, &mut prefix);
        sink.bytes
    }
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

enum ReadOutcome {
    Text,
    Binary,
    TooLarge,
}

/// Read the file (bounded to `MAX_FILE_BYTES`) and check its entire content
/// for binary data before emitting it, so files changed after the walk never
/// sneak binary bytes into the prompt.
fn read_content(path: &Path, buf: &mut Vec<u8>) -> io::Result<ReadOutcome> {
    buf.clear();
    let mut file = File::open(path)?;
    // Keep the working buffer bounded by a small increment instead of
    // reserving the whole file (up to 8 MiB) up front; the prompt is never
    // assembled in memory, only one file is buffered at a time.
    buf.reserve(64 * 1024);
    io::Read::take(&mut file, MAX_FILE_BYTES + 1).read_to_end(buf)?;
    if buf.len() as u64 > MAX_FILE_BYTES {
        return Ok(ReadOutcome::TooLarge);
    }
    if is_binary(buf) {
        return Ok(ReadOutcome::Binary);
    }
    Ok(ReadOutcome::Text)
}

fn display_path_string(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let raw: &str = &raw;
    if cfg!(windows) {
        raw.strip_prefix(r"\\?\").unwrap_or(raw).replace('\\', "/")
    } else {
        // Backslash is a legal file-name character on Unix; keep it verbatim.
        raw.to_string()
    }
}

/// Render control characters in a displayed path as visible escapes so a
/// filename containing a newline cannot break the source tree or file header.
fn escape_display(text: &str) -> Cow<'_, str> {
    if !text.chars().any(char::is_control) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            c => out.push(c),
        }
    }
    Cow::Owned(out)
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

pub(crate) fn canonical_or_joined(path: &str) -> std::path::PathBuf {
    if let Ok(abs) = std::fs::canonicalize(path) {
        return abs;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    cwd.join(path)
}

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

pub fn root_name(root_path: &str) -> String {
    canonical_or_joined(root_path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| root_path.to_string())
}

fn path_prefix(root_path: &str, absolute_paths: bool) -> String {
    if absolute_paths {
        let mut prefix = absolute_root(root_path);
        if !prefix.ends_with('/') {
            prefix.push('/');
        }
        prefix
    } else {
        String::new()
    }
}

/// Exact header emitted by `render_md` before the source tree body. This is
/// the single source of truth shared by the renderer, the dry-run estimate
/// and the `-O` overwrite guard: any change here moves all three in lockstep,
/// so the guard can never go stale against the real output.
pub fn md_prompt_header(project_name: &str) -> String {
    format!("Project Path: {project_name}\n\nSource Tree:\n\n```txt\n{project_name}\n")
}

/// Exact header emitted by `render_md` when `--no-files` skips the source tree.
/// Shared with `estimate_md_bytes` so both stay in lockstep.
pub fn md_prompt_header_no_tree(project_name: &str) -> String {
    format!("Project Path: {project_name}\n\n")
}

/// Exact leading bytes emitted by `render_md` before the source tree body:
/// the optional raw instructions text followed by [`md_prompt_header`].
/// Shared with the `-O` overwrite guard so a prompt generated with
/// `--instructions` is still recognized as generated output.
pub fn md_prompt_prefix(project_name: &str, instructions: Option<&str>) -> String {
    md_prompt_prefix_with_tree(project_name, instructions, true)
}

/// Exact leading bytes emitted by `render_md` under `--no-files`: the optional
/// raw instructions text followed by [`md_prompt_header_no_tree`]. Shared with
/// the `-O` overwrite guard so previously generated no-tree prompts are
/// recognized as generated output.
pub fn md_prompt_prefix_no_tree(project_name: &str, instructions: Option<&str>) -> String {
    md_prompt_prefix_with_tree(project_name, instructions, false)
}

fn md_prompt_prefix_with_tree(
    project_name: &str,
    instructions: Option<&str>,
    include_tree: bool,
) -> String {
    let mut out = Vec::new();
    if let Some(content) = instructions_content(instructions) {
        let _ = write_instructions_md(&mut out, content);
    }
    let header = if include_tree {
        md_prompt_header(project_name)
    } else {
        md_prompt_header_no_tree(project_name)
    };
    out.extend_from_slice(header.as_bytes());
    String::from_utf8(out).expect("md prompt prefix is valid UTF-8")
}

/// Exact header emitted by `render_xml` for the `<project>` element, with the
/// project name already XML-escaped. Shared by the renderer, the dry-run
/// estimate and the `-O` overwrite guard.
pub fn xml_prompt_header(project_name: &str) -> String {
    let mut name = Vec::new();
    let _ = write_xml_escaped(&mut name, project_name.as_bytes());
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<project name=\"{}\">\n",
        String::from_utf8_lossy(&name)
    )
}

/// Opening of every JSON prompt, shared by `render_json` and the `-O`
/// overwrite guard so the two cannot drift apart.
pub const JSON_PROMPT_OPEN: &str = "[\n";

/// Start of a JSON instructions entry, written by `render_json`.
pub const JSON_INSTRUCTIONS_START: &str = "  {\"type\":\"instructions\",\"content\":\"";

/// Start of a JSON file entry, written by `render_json`.
pub const JSON_FILE_START: &str = "  {\"path\":\"";

/// Start of a JSON diff section entry, written by `render_json`.
pub const JSON_SECTION_START: &str = "  {\"type\":\"section\",\"heading\":\"";

/// Body field value prefix that every generated JSON entry contains; combined
/// with [`json_prompt_starts_with`] it keeps a source file that merely starts
/// with `[` from being mistaken for generated output.
pub const JSON_BODY_MARKER: &str = "\"content\":\"";

/// True when `text` starts with the opening of a JSON prompt followed by the
/// start of an entry emitted by `render_json` (file, instructions or section).
pub fn json_prompt_starts_with(text: &str) -> bool {
    let Some(rest) = text.strip_prefix(JSON_PROMPT_OPEN) else {
        return false;
    };
    rest.starts_with(JSON_FILE_START)
        || rest.starts_with(JSON_INSTRUCTIONS_START)
        || rest.starts_with(JSON_SECTION_START)
}

fn write_section(w: &mut (impl Write + ?Sized), section: &DiffSection<'_>) -> io::Result<()> {
    writeln!(w, "{}\n", section.heading)?;
    write_fenced(w, section.content.as_bytes(), section.language, false)?;
    w.write_all(b"\n")
}

fn instructions_content(instructions: Option<&str>) -> Option<&str> {
    instructions.filter(|content| !content.is_empty())
}

/// Newlines needed after `content` to leave at least one blank line before
/// `Project Path:`, shared by rendering and the dry-run estimate so they cannot
/// drift apart. Empty content needs no padding and adds no text.
fn instructions_md_padding(content: &str) -> &'static str {
    if content.is_empty() || content.ends_with("\n\n") {
        ""
    } else if content.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    }
}

/// Emit the instructions file verbatim at the start of the prompt, with no
/// heading and no code fence, so backticks or Markdown syntax are preserved.
/// Only adds newlines when needed to leave at least one blank line before
/// `Project Path:`; content that already ends with a blank line is untouched.
fn write_instructions_md(w: &mut (impl Write + ?Sized), content: &str) -> io::Result<()> {
    w.write_all(content.as_bytes())?;
    w.write_all(instructions_md_padding(content).as_bytes())
}

#[derive(Clone, Copy)]
pub struct RenderOptions<'a> {
    pub root_path: &'a str,
    pub absolute_paths: bool,
    pub instructions: Option<&'a str>,
    pub format: Format,
    /// `--no-files` skips source file bodies (and the source tree block in
    /// Markdown mode).
    pub no_files: bool,
}

pub fn render_stream<W: Write + ?Sized, E: Write>(
    root: &Path,
    opts: RenderOptions<'_>,
    files: &[FileEntry],
    sections: &[DiffSection<'_>],
    w: &mut W,
    warn: &mut E,
) -> io::Result<()> {
    match opts.format {
        Format::Md => render_md(root, opts, files, sections, w, warn),
        Format::Xml => render_xml(root, opts, files, sections, w, warn),
        Format::Json => render_json(root, opts, files, sections, w, warn),
    }
}

/// Re-check scanned files just before rendering so vanished, oversized, or
/// non-regular files never enter any output format. Returns display paths for
/// Markdown headers/warnings; XML and JSON use the raw (escaped) path instead.
fn live_files<'a, E: Write>(
    root: &Path,
    path_prefix: &str,
    files: &'a [FileEntry],
    warn: &mut E,
) -> io::Result<Vec<(&'a FileEntry, String)>> {
    let mut full_path = root.to_path_buf();
    let mut live = Vec::with_capacity(files.len());
    for file in files {
        full_path.clear();
        full_path.push(root);
        full_path.push(&file.path);
        let shown = format!("{path_prefix}{}", escape_display(&file.path));
        match fs::symlink_metadata(&full_path) {
            Ok(meta) if !meta.file_type().is_file() => {
                writeln!(
                    warn,
                    "warning: skipping '{shown}' (no longer a regular file)"
                )?;
            }
            Ok(meta) if meta.len() > MAX_FILE_BYTES => {
                writeln!(
                    warn,
                    "warning: skipping '{shown}' (exceeds {} MiB)",
                    MAX_FILE_BYTES / (1024 * 1024)
                )?;
            }
            Ok(_) => live.push((file, shown)),
            Err(err) => {
                writeln!(warn, "warning: cannot read '{shown}': {err}")?;
            }
        }
    }
    Ok(live)
}

fn render_md<W: Write + ?Sized, E: Write>(
    root: &Path,
    opts: RenderOptions<'_>,
    files: &[FileEntry],
    sections: &[DiffSection<'_>],
    w: &mut W,
    warn: &mut E,
) -> io::Result<()> {
    // Project Path and the tree root always use the project folder name, as in
    // the upstream tool; --absolute-paths only prefixes file headers.
    let project_name = root_name(opts.root_path);
    let path_prefix = path_prefix(opts.root_path, opts.absolute_paths);

    let live = if opts.no_files {
        Vec::new()
    } else {
        live_files(root, &path_prefix, files, warn)?
    };
    let mut full_path = root.to_path_buf();

    w.write_all(
        md_prompt_prefix_with_tree(&project_name, opts.instructions, !opts.no_files).as_bytes(),
    )?;
    if !opts.no_files {
        let mut tree = Node::new(true);
        for (file, _) in &live {
            let display = escape_display(&file.path);
            tree.insert(&display);
        }
        let mut prefix = String::new();
        tree.write_tree(w, &mut prefix)?;
        w.write_all(b"```\n\n")?;
    }

    let mut buf = Vec::with_capacity(8192);
    for (file, shown) in live {
        full_path.clear();
        full_path.push(root);
        full_path.push(&file.path);
        match read_content(&full_path, &mut buf) {
            Ok(ReadOutcome::Text) => {
                if shown.contains('`') {
                    writeln!(w, "`` {shown} ``:\n")?;
                } else {
                    write!(w, "`{shown}`:\n\n")?;
                }
                write_fenced(w, &buf, file.extension.as_str(), true)?;
                w.write_all(b"\n")?;
            }
            Ok(ReadOutcome::Binary) => {
                writeln!(warn, "warning: skipping '{shown}' (binary content)")?;
            }
            Ok(ReadOutcome::TooLarge) => {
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

    for diff in sections.iter().filter(|diff| diff.has_content()) {
        write_section(w, diff)?;
    }
    Ok(())
}

fn warn_read_outcome<E: Write>(warn: &mut E, shown: &str, outcome: ReadOutcome) -> io::Result<()> {
    match outcome {
        ReadOutcome::Binary => writeln!(warn, "warning: skipping '{shown}' (binary content)"),
        ReadOutcome::TooLarge => writeln!(
            warn,
            "warning: skipping '{shown}' (exceeds {} MiB)",
            MAX_FILE_BYTES / (1024 * 1024)
        ),
        ReadOutcome::Text => Ok(()),
    }
}

fn render_xml<W: Write + ?Sized, E: Write>(
    root: &Path,
    opts: RenderOptions<'_>,
    files: &[FileEntry],
    sections: &[DiffSection<'_>],
    w: &mut W,
    warn: &mut E,
) -> io::Result<()> {
    let project_name = root_name(opts.root_path);
    let prefix = path_prefix(opts.root_path, opts.absolute_paths);
    let live = if opts.no_files {
        Vec::new()
    } else {
        live_files(root, &prefix, files, warn)?
    };

    w.write_all(xml_prompt_header(&project_name).as_bytes())?;
    if let Some(instructions) = instructions_content(opts.instructions) {
        w.write_all(b"  <instructions>")?;
        write_xml_escaped(w, instructions.as_bytes())?;
        w.write_all(b"</instructions>\n")?;
    }
    w.write_all(b"  <files>\n")?;
    let mut full_path = root.to_path_buf();
    let mut buf = Vec::with_capacity(8192);
    for (file, shown) in &live {
        full_path.clear();
        full_path.push(root);
        full_path.push(&file.path);
        let path = format!("{prefix}{}", file.path);
        match read_content(&full_path, &mut buf) {
            Ok(ReadOutcome::Text) => {
                w.write_all(b"    <file path=\"")?;
                write_xml_escaped(w, path.as_bytes())?;
                w.write_all(b"\">")?;
                write_xml_escaped(w, &buf)?;
                w.write_all(b"</file>\n")?;
            }
            Ok(outcome) => warn_read_outcome(warn, shown, outcome)?,
            Err(err) => writeln!(warn, "warning: cannot read '{shown}': {err}")?,
        }
    }
    w.write_all(b"  </files>\n")?;
    for diff in sections.iter().filter(|diff| diff.has_content()) {
        w.write_all(b"  <section heading=\"")?;
        write_xml_escaped(w, diff.heading.as_bytes())?;
        w.write_all(b"\">")?;
        write_xml_escaped(w, diff.content.as_bytes())?;
        w.write_all(b"</section>\n")?;
    }
    w.write_all(b"</project>\n")
}

fn render_json<W: Write + ?Sized, E: Write>(
    root: &Path,
    opts: RenderOptions<'_>,
    files: &[FileEntry],
    sections: &[DiffSection<'_>],
    w: &mut W,
    warn: &mut E,
) -> io::Result<()> {
    let prefix = path_prefix(opts.root_path, opts.absolute_paths);
    let live = if opts.no_files {
        Vec::new()
    } else {
        live_files(root, &prefix, files, warn)?
    };

    let mut entries = 0usize;
    w.write_all(JSON_PROMPT_OPEN.as_bytes())?;
    if let Some(instructions) = instructions_content(opts.instructions) {
        w.write_all(JSON_INSTRUCTIONS_START.as_bytes())?;
        write_json_escaped(w, instructions.as_bytes())?;
        w.write_all(b"\"}")?;
        entries += 1;
    }
    let mut full_path = root.to_path_buf();
    let mut buf = Vec::with_capacity(8192);
    for (file, shown) in &live {
        full_path.clear();
        full_path.push(root);
        full_path.push(&file.path);
        let path = format!("{prefix}{}", file.path);
        match read_content(&full_path, &mut buf) {
            Ok(ReadOutcome::Text) => {
                if entries > 0 {
                    w.write_all(b",\n")?;
                }
                entries += 1;
                w.write_all(JSON_FILE_START.as_bytes())?;
                write_json_escaped(w, path.as_bytes())?;
                w.write_all(b"\",\"language\":\"")?;
                write_json_escaped(w, file.extension.as_str().as_bytes())?;
                w.write_all(b"\",\"content\":\"")?;
                write_json_escaped(w, &buf)?;
                w.write_all(b"\"}")?;
            }
            Ok(outcome) => warn_read_outcome(warn, shown, outcome)?,
            Err(err) => writeln!(warn, "warning: cannot read '{shown}': {err}")?,
        }
    }
    for diff in sections.iter().filter(|diff| diff.has_content()) {
        if entries > 0 {
            w.write_all(b",\n")?;
        }
        entries += 1;
        w.write_all(JSON_SECTION_START.as_bytes())?;
        write_json_escaped(w, diff.heading.as_bytes())?;
        w.write_all(b"\",\"content\":\"")?;
        write_json_escaped(w, diff.content.as_bytes())?;
        w.write_all(b"\"}")?;
    }
    if entries > 0 {
        w.write_all(b"\n")?;
    }
    w.write_all(b"]\n")
}

fn section_bytes(section: &DiffSection<'_>) -> usize {
    let mut bytes = section.heading.len() + 2;
    // Diff content can also contain backtick runs, so use the same fence
    // length that write_fenced will choose during rendering.
    let fence_len = fence_for(section.content.as_bytes());
    bytes += fence_len
        + section.language.len()
        + 1
        + section.content.len()
        + usize::from(!section.content.ends_with('\n'))
        + fence_len
        + 1;
    bytes + 1
}

/// Prompt size in bytes computed from walk-time sizes and layout overhead,
/// without reading file contents. Fence lengths for files are carried by
/// [`FileEntry`] so embedded backticks are accounted for exactly.
///
/// `files` must come from a walk with `estimate_lengths = true` (the
/// `--dry-run` path in `main.rs`): otherwise the fence and escaped-length
/// fields are zeroed and the estimate would silently undercount. The debug
/// assertion catches a mis-wired caller in debug builds.
pub fn estimate_bytes(
    opts: RenderOptions<'_>,
    files: &[FileEntry],
    sections: &[DiffSection<'_>],
) -> usize {
    debug_assert!(
        files.iter().all(FileEntry::has_estimated_lengths),
        "estimate_bytes requires entries collected with estimate_lengths = true"
    );
    match opts.format {
        Format::Md => estimate_md_bytes(opts, files, sections),
        Format::Xml => estimate_xml_bytes(opts, files, sections),
        Format::Json => estimate_json_bytes(opts, files, sections),
    }
}

fn estimate_md_bytes(
    opts: RenderOptions<'_>,
    files: &[FileEntry],
    sections: &[DiffSection<'_>],
) -> usize {
    let project_name = root_name(opts.root_path);
    let mut bytes =
        md_prompt_prefix_with_tree(&project_name, opts.instructions, !opts.no_files).len();
    if !opts.no_files {
        let prefix = path_prefix(opts.root_path, opts.absolute_paths);
        let mut tree = Node::new(true);
        for file in files {
            let display = escape_display(&file.path);
            tree.insert(&display);
        }
        bytes += tree.tree_bytes("") + b"```\n\n".len();

        for file in files {
            let display = escape_display(&file.path);
            let shown_len = prefix.len() + display.len();
            // "`shown`:\n\n" or "`` shown ``:\n\n" (writeln adds the second \n).
            bytes += shown_len
                + if prefix.contains('`') || display.contains('`') {
                    9
                } else {
                    5
                };
            // Open fence + language + \n + content + extra \n + close fence + \n,
            // then one blank line after the block.
            let fence_len = file.fence_len.max(3);
            bytes += fence_len
                + file.extension.as_str().len()
                + 1
                + file.size as usize
                + 1
                + fence_len
                + 1
                + 1;
        }
    }

    for diff in sections.iter().filter(|diff| diff.has_content()) {
        bytes += section_bytes(diff);
    }
    bytes
}

fn estimate_xml_bytes(
    opts: RenderOptions<'_>,
    files: &[FileEntry],
    sections: &[DiffSection<'_>],
) -> usize {
    let header = xml_prompt_header(&root_name(opts.root_path));
    let mut bytes = header.len() + b"  <files>\n  </files>\n</project>\n".len();
    if let Some(instructions) = instructions_content(opts.instructions) {
        bytes += b"  <instructions>".len()
            + xml_escaped_len(instructions.as_bytes())
            + b"</instructions>\n".len();
    }
    if !opts.no_files {
        let prefix = path_prefix(opts.root_path, opts.absolute_paths);
        for file in files {
            let path = format!("{prefix}{}", file.path);
            bytes += b"    <file path=\"".len()
                + xml_escaped_len(path.as_bytes())
                + b"\">".len()
                + file.xml_escaped_len
                + b"</file>\n".len();
        }
    }
    for diff in sections.iter().filter(|diff| diff.has_content()) {
        bytes += b"  <section heading=\"".len()
            + xml_escaped_len(diff.heading.as_bytes())
            + b"\">".len()
            + xml_escaped_len(diff.content.as_bytes())
            + b"</section>\n".len();
    }
    bytes
}

fn estimate_json_bytes(
    opts: RenderOptions<'_>,
    files: &[FileEntry],
    sections: &[DiffSection<'_>],
) -> usize {
    let mut entries = 0usize;
    let mut commas = 0usize;
    let mut bytes = b"[\n]\n".len();
    if let Some(instructions) = instructions_content(opts.instructions) {
        bytes += b"  {\"type\":\"instructions\",\"content\":\"".len()
            + json_escaped_len(instructions.as_bytes())
            + b"\"}".len();
        entries += 1;
    }
    if !opts.no_files {
        let prefix = path_prefix(opts.root_path, opts.absolute_paths);
        for file in files {
            let path = format!("{prefix}{}", file.path);
            bytes += b"  {\"path\":\"".len()
                + json_escaped_len(path.as_bytes())
                + b"\",\"language\":\"".len()
                + json_escaped_len(file.extension.as_str().as_bytes())
                + b"\",\"content\":\"".len()
                + file.json_escaped_len
                + b"\"}".len();
            if entries > 0 {
                commas += 1;
            }
            entries += 1;
        }
    }
    for diff in sections.iter().filter(|diff| diff.has_content()) {
        bytes += b"  {\"type\":\"section\",\"heading\":\"".len()
            + json_escaped_len(diff.heading.as_bytes())
            + b"\",\"content\":\"".len()
            + json_escaped_len(diff.content.as_bytes())
            + b"\"}".len();
        if entries > 0 {
            commas += 1;
        }
        entries += 1;
    }
    if entries > 0 {
        bytes += 1;
    }
    bytes + commas * b",\n".len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn ro<'a>(root_path: &'a str, absolute_paths: bool) -> RenderOptions<'a> {
        RenderOptions {
            root_path,
            absolute_paths,
            instructions: None,
            format: Format::Md,
            no_files: false,
        }
    }

    fn render_test_prompt(
        root: &Path,
        files: &[FileEntry],
        sections: &[DiffSection<'_>],
    ) -> String {
        let mut out = Vec::new();
        let mut warn = Vec::new();
        render_stream(
            root,
            ro("/tmp/demo", false),
            files,
            sections,
            &mut out,
            &mut warn,
        )
        .expect("render fails");
        assert!(warn.is_empty());
        String::from_utf8(out).expect("invalid utf8")
    }

    fn render_with_options(
        root: &Path,
        opts: RenderOptions<'_>,
        files: &[FileEntry],
        sections: &[DiffSection<'_>],
    ) -> String {
        let mut out = Vec::new();
        let mut warn = Vec::new();
        render_stream(root, opts, files, sections, &mut out, &mut warn).expect("render fails");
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
    fn escape_display_formats_control_characters() {
        assert_eq!(escape_display("plain.rs"), "plain.rs");
        assert_eq!(escape_display("a\nb\rc\td.rs"), "a\\nb\\rc\\td.rs");
        assert_eq!(escape_display("esc\x1b.rs"), "esc\\u{1b}.rs");
    }

    #[test]
    fn tree_bytes_matches_written_tree_length() {
        let mut tree = Node::new(true);
        for path in [
            "src/main.rs",
            "src/lib.rs",
            "docs/guide.md",
            "docs/nested/中文.rs",
            "a\nb.rs",
        ] {
            tree.insert(&escape_display(path));
        }
        let mut written = Vec::new();
        let mut prefix = String::new();
        tree.write_tree(&mut written, &mut prefix).unwrap();
        assert_eq!(written.len(), tree.tree_bytes(""));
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
                size: 5,
                fence_len: 3,
                xml_escaped_len: 0,
                json_escaped_len: 0,
            },
            FileEntry {
                path: "docs/guide.md".into(),
                extension: "md".into(),
                size: 5,
                fence_len: 3,
                xml_escaped_len: 0,
                json_escaped_len: 0,
            },
        ];
        let prompt = render_test_prompt(&dir, &files, &[]);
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
                size: 21,
                fence_len: 4,
                xml_escaped_len: 0,
                json_escaped_len: 0,
            },
            FileEntry {
                path: "diff.txt".into(),
                extension: "txt".into(),
                size: 9,
                fence_len: 5,
                xml_escaped_len: 0,
                json_escaped_len: 0,
            },
        ];
        let prompt = render_test_prompt(&dir, &files, &[]);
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
            size: 1,
            fence_len: 3,
            xml_escaped_len: 0,
            json_escaped_len: 0,
        }];
        let with_diff = render_test_prompt(
            &dir,
            &files,
            &[DiffSection {
                heading: "Git Staged:",
                content: "+added line\n",
                language: "diff",
            }],
        );
        assert!(with_diff.contains("Git Staged:\n\n```diff\n+added line\n```"));
        let no_diff = render_test_prompt(
            &dir,
            &files,
            &[DiffSection {
                heading: "Git Staged:",
                content: "",
                language: "diff",
            }],
        );
        assert!(!no_diff.contains("Git Staged:"));
        let branch = render_test_prompt(
            &dir,
            &files,
            &[DiffSection {
                heading: "Git Diff between Branches (main..dev):",
                content: "+added line\n",
                language: "diff",
            }],
        );
        assert!(
            branch.contains("Git Diff between Branches (main..dev):\n\n```diff\n+added line\n```")
        );
        let log = render_test_prompt(
            &dir,
            &files,
            &[DiffSection {
                heading: "Git Log between Branches (main..dev):",
                content: "abcd123 dev-commit\n",
                language: "text",
            }],
        );
        assert!(
            log.contains(
                "Git Log between Branches (main..dev):\n\n```text\nabcd123 dev-commit\n```"
            )
        );
        let combined = render_test_prompt(
            &dir,
            &files,
            &[
                DiffSection {
                    heading: "Git Diff between Branches (main..dev):",
                    content: "+added line\n",
                    language: "diff",
                },
                DiffSection {
                    heading: "Git Log between Branches (main..dev):",
                    content: "abcd123 dev-commit\n",
                    language: "text",
                },
            ],
        );
        let diff_pos = combined
            .find("Git Diff between Branches (main..dev):\n\n```diff\n+added line\n```")
            .unwrap();
        let log_pos = combined
            .find("Git Log between Branches (main..dev):\n\n```text\nabcd123 dev-commit\n```")
            .unwrap();
        assert!(diff_pos < log_pos, "{combined}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn trailing_newline_is_visible_in_fenced_file_block() {
        let dir = fixture("newline", &[("a.txt", "hello\n"), ("b.txt", "hello")]);
        let files = vec![
            FileEntry {
                path: "a.txt".into(),
                extension: "txt".into(),
                size: 6,
                fence_len: 3,
                xml_escaped_len: 0,
                json_escaped_len: 0,
            },
            FileEntry {
                path: "b.txt".into(),
                extension: "txt".into(),
                size: 5,
                fence_len: 3,
                xml_escaped_len: 0,
                json_escaped_len: 0,
            },
        ];
        let prompt = render_test_prompt(&dir, &files, &[]);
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
            size: 5,
            fence_len: 3,
            xml_escaped_len: 0,
            json_escaped_len: 0,
        }];
        let root_str = dir.to_string_lossy().into_owned();
        let mut out = Vec::new();
        let mut warn = Vec::new();
        render_stream(&dir, ro(&root_str, true), &files, &[], &mut out, &mut warn)
            .expect("render fails");
        let prompt = String::from_utf8(out).unwrap();
        let shown_root = absolute_root(&root_str);
        assert!(prompt.contains(&format!("Project Path: {}", root_name(&root_str))));
        let header = format!("`{shown_root}/src/main.rs`:\n\n```rs\nhello\n```");
        assert!(prompt.contains(&header));
        assert!(prompt.contains("└── main.rs"));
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
            size: 5,
            fence_len: 3,
            xml_escaped_len: 0,
            json_escaped_len: 0,
        }];
        let mut out = Vec::new();
        let mut warn = Vec::new();
        render_stream(&dir, ro(".", false), &files, &[], &mut out, &mut warn).unwrap();
        let warning = String::from_utf8(warn).unwrap();
        assert!(warning.contains("warning: skipping 'big.txt'"));
        let prompt = String::from_utf8(out).unwrap();
        assert!(!prompt.contains("big.txt`:\n\n"));
        // Grown past the limit after the walk: dropped from the tree as well.
        assert!(!prompt.contains("big.txt"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn estimate_matches_rendered_bytes() {
        let dir = fixture(
            "estimate",
            &[
                ("a.txt", "hello"),
                ("b.txt", "hello\n"),
                ("src/c.rs", "fn main() {}\n"),
                ("weird`name.txt", "x\n"),
            ],
        );
        let files = vec![
            FileEntry {
                path: "a.txt".into(),
                extension: "txt".into(),
                size: 5,
                fence_len: 3,
                xml_escaped_len: 0,
                json_escaped_len: 0,
            },
            FileEntry {
                path: "b.txt".into(),
                extension: "txt".into(),
                size: 6,
                fence_len: 3,
                xml_escaped_len: 0,
                json_escaped_len: 0,
            },
            FileEntry {
                path: "src/c.rs".into(),
                extension: "rs".into(),
                size: 13,
                fence_len: 3,
                xml_escaped_len: 0,
                json_escaped_len: 0,
            },
            FileEntry {
                path: "weird`name.txt".into(),
                extension: "txt".into(),
                size: 2,
                fence_len: 3,
                xml_escaped_len: 0,
                json_escaped_len: 0,
            },
        ];
        let root_str = dir.to_string_lossy().into_owned();
        for absolute in [false, true] {
            for sections in [
                vec![],
                vec![DiffSection {
                    heading: "Git Staged:",
                    content: "+added\n",
                    language: "diff",
                }],
                vec![DiffSection {
                    heading: "Git Diff between Branches (main..dev):",
                    content: "+added",
                    language: "diff",
                }],
                vec![DiffSection {
                    heading: "Git Log between Branches (main..dev):",
                    content: "abcd123 dev-commit\n",
                    language: "text",
                }],
                vec![
                    DiffSection {
                        heading: "Git Diff between Branches (main..dev):",
                        content: "+added\n",
                        language: "diff",
                    },
                    DiffSection {
                        heading: "Git Log between Branches (main..dev):",
                        content: "abcd123 dev-commit\n",
                        language: "text",
                    },
                ],
            ] {
                let mut counter = CountingWriter::new(Vec::new());
                let mut warn = Vec::new();
                render_stream(
                    &dir,
                    ro(&root_str, absolute),
                    &files,
                    &sections,
                    &mut counter,
                    &mut warn,
                )
                .unwrap();
                assert!(warn.is_empty());
                assert_eq!(
                    counter.bytes,
                    estimate_bytes(ro(&root_str, absolute), &files, &sections),
                    "absolute={absolute}, sections={sections:?}"
                );
            }
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn estimate_matches_rendered_bytes_with_long_fences() {
        let dir = fixture("estimate-fences", &[("f.md", "````\nx")]);
        let files = vec![FileEntry {
            path: "f.md".into(),
            extension: "md".into(),
            size: 6,
            fence_len: 5,
            xml_escaped_len: 0,
            json_escaped_len: 0,
        }];
        let mut counter = CountingWriter::new(Vec::new());
        let mut warn = Vec::new();
        render_stream(&dir, ro(".", false), &files, &[], &mut counter, &mut warn).unwrap();
        assert_eq!(counter.bytes, estimate_bytes(ro(".", false), &files, &[]));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn binary_replacement_after_scan_is_skipped() {
        let dir = fixture("toctou-binary", &[("a.txt", "hello")]);
        let files = vec![FileEntry {
            path: "a.txt".into(),
            extension: "txt".into(),
            size: 5,
            fence_len: 3,
            xml_escaped_len: 0,
            json_escaped_len: 0,
        }];
        fs::write(dir.join("a.txt"), b"\0\0binary").unwrap();
        let mut out = Vec::new();
        let mut warn = Vec::new();
        render_stream(&dir, ro(".", false), &files, &[], &mut out, &mut warn).unwrap();
        assert!(
            String::from_utf8(warn)
                .unwrap()
                .contains("(binary content)")
        );
        let prompt = String::from_utf8(out).unwrap();
        assert!(prompt.contains("└── a.txt"));
        assert!(!prompt.contains("`a.txt`:\n\n"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn large_binary_replacement_is_skipped_from_header() {
        let dir = fixture("toctou-large-binary", &[("a.bin", "small")]);
        let mut blob = vec![b'A'; 512 * 1024];
        blob[0] = 0;
        fs::write(dir.join("a.bin"), &blob).unwrap();
        let files = vec![FileEntry {
            path: "a.bin".into(),
            extension: "bin".into(),
            size: 5,
            fence_len: 3,
            xml_escaped_len: 0,
            json_escaped_len: 0,
        }];
        let mut out = Vec::new();
        let mut warn = Vec::new();
        render_stream(&dir, ro(".", false), &files, &[], &mut out, &mut warn).unwrap();
        assert!(
            String::from_utf8(warn)
                .unwrap()
                .contains("(binary content)")
        );
        let prompt = String::from_utf8(out).unwrap();
        assert!(prompt.contains("└── a.bin"));
        assert!(!prompt.contains("`a.bin`:\n\n"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn vanished_file_is_removed_from_tree() {
        let dir = fixture("toctou-vanished", &[("keep.txt", "kept")]);
        let files = vec![
            FileEntry {
                path: "gone.txt".into(),
                extension: "txt".into(),
                size: 3,
                fence_len: 3,
                xml_escaped_len: 0,
                json_escaped_len: 0,
            },
            FileEntry {
                path: "keep.txt".into(),
                extension: "txt".into(),
                size: 4,
                fence_len: 3,
                xml_escaped_len: 0,
                json_escaped_len: 0,
            },
        ];
        let mut out = Vec::new();
        let mut warn = Vec::new();
        render_stream(&dir, ro(".", false), &files, &[], &mut out, &mut warn).unwrap();
        assert!(
            String::from_utf8(warn)
                .unwrap()
                .contains("cannot read 'gone.txt'")
        );
        let prompt = String::from_utf8(out).unwrap();
        assert!(!prompt.contains("gone.txt"));
        assert!(prompt.contains("└── keep.txt"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn directory_replacement_after_scan_is_skipped() {
        let dir = fixture("toctou-dir", &[("a.txt", "hello")]);
        let files = vec![FileEntry {
            path: "a.txt".into(),
            extension: "txt".into(),
            size: 5,
            fence_len: 3,
            xml_escaped_len: 0,
            json_escaped_len: 0,
        }];
        fs::remove_file(dir.join("a.txt")).unwrap();
        fs::create_dir(dir.join("a.txt")).unwrap();
        let mut out = Vec::new();
        let mut warn = Vec::new();
        render_stream(&dir, ro(".", false), &files, &[], &mut out, &mut warn).unwrap();
        assert!(
            String::from_utf8(warn)
                .unwrap()
                .contains("(no longer a regular file)")
        );
        assert!(!String::from_utf8(out).unwrap().contains("a.txt"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlink_replacement_after_scan_is_skipped() {
        let dir = fixture(
            "toctou-symlink",
            &[("a.txt", "hello"), ("target.txt", "secret\n")],
        );
        let files = vec![FileEntry {
            path: "a.txt".into(),
            extension: "txt".into(),
            size: 5,
            fence_len: 3,
            xml_escaped_len: 0,
            json_escaped_len: 0,
        }];
        fs::remove_file(dir.join("a.txt")).unwrap();
        std::os::unix::fs::symlink("target.txt", dir.join("a.txt")).unwrap();
        let mut out = Vec::new();
        let mut warn = Vec::new();
        render_stream(&dir, ro(".", false), &files, &[], &mut out, &mut warn).unwrap();
        assert!(
            String::from_utf8(warn)
                .unwrap()
                .contains("(no longer a regular file)")
        );
        let prompt = String::from_utf8(out).unwrap();
        assert!(!prompt.contains("a.txt"));
        assert!(!prompt.contains("secret"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn md_prompt_prefix_matches_rendered_prompt_with_instructions() {
        let dir = fixture("md-prefix", &[("a.txt", "hello")]);
        let files = vec![FileEntry {
            path: "a.txt".into(),
            extension: "txt".into(),
            size: 5,
            fence_len: 3,
            xml_escaped_len: 0,
            json_escaped_len: 0,
        }];
        let instructions = "Be concise.\n";
        let mut out = Vec::new();
        let mut warn = Vec::new();
        let opts = RenderOptions {
            root_path: "/tmp/demo",
            absolute_paths: false,
            instructions: Some(instructions),
            format: Format::Md,
            no_files: false,
        };
        render_stream(&dir, opts, &files, &[], &mut out, &mut warn).unwrap();
        let prompt = String::from_utf8(out).unwrap();
        assert!(prompt.starts_with(&md_prompt_prefix("demo", Some(instructions))));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(
        expected = "estimate_bytes requires entries collected with estimate_lengths = true"
    )]
    fn estimate_bytes_rejects_entries_without_estimated_lengths() {
        let files = [FileEntry {
            path: "a.txt".into(),
            extension: "txt".into(),
            size: 5,
            fence_len: 0,
            xml_escaped_len: 0,
            json_escaped_len: 0,
        }];
        let _ = estimate_bytes(ro(".", false), &files, &[]);
    }

    #[test]
    fn json_signature_predicate_matches_every_first_entry_kind() {
        let dir = fixture("json-signature", &[("a.txt", "hello")]);
        let files = vec![FileEntry {
            path: "a.txt".into(),
            extension: "txt".into(),
            size: 5,
            fence_len: 3,
            xml_escaped_len: 0,
            json_escaped_len: 0,
        }];
        let sections = vec![DiffSection {
            heading: "Changes",
            content: "diff --git\n",
            language: "diff",
        }];
        let json_opts = |instructions| RenderOptions {
            root_path: "/tmp/demo",
            absolute_paths: false,
            instructions,
            format: Format::Json,
            no_files: false,
        };

        let file_first = render_with_options(&dir, json_opts(None), &files, &[]);
        assert!(file_first.starts_with(&format!("{}{}", JSON_PROMPT_OPEN, JSON_FILE_START)));
        assert!(json_prompt_starts_with(&file_first));
        assert!(file_first.contains(JSON_BODY_MARKER));

        let instructions_first =
            render_with_options(&dir, json_opts(Some("Be concise.\n")), &files, &[]);
        assert!(
            instructions_first
                .starts_with(&format!("{}{}", JSON_PROMPT_OPEN, JSON_INSTRUCTIONS_START))
        );
        assert!(json_prompt_starts_with(&instructions_first));
        assert!(instructions_first.contains(JSON_BODY_MARKER));

        let section_first = render_with_options(&dir, json_opts(None), &[], &sections);
        assert!(section_first.starts_with(&format!("{}{}", JSON_PROMPT_OPEN, JSON_SECTION_START)));
        assert!(json_prompt_starts_with(&section_first));
        assert!(section_first.contains(JSON_BODY_MARKER));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn instructions_section_comes_first_and_matches_estimate() {
        let dir = fixture("instructions", &[("a.txt", "hello")]);
        let files = vec![FileEntry {
            path: "a.txt".into(),
            extension: "txt".into(),
            size: 5,
            fence_len: 3,
            xml_escaped_len: 0,
            json_escaped_len: 0,
        }];
        let instructions = "Be concise.\n";
        let mut counter = CountingWriter::new(Vec::new());
        let mut warn = Vec::new();
        let opts = RenderOptions {
            root_path: ".",
            absolute_paths: false,
            instructions: Some(instructions),
            format: Format::Md,
            no_files: false,
        };
        render_stream(&dir, opts, &files, &[], &mut counter, &mut warn).unwrap();
        assert!(warn.is_empty());
        let prompt = String::from_utf8(counter.inner).unwrap();
        assert!(
            prompt.starts_with("Be concise.\n\nProject Path:"),
            "{prompt}"
        );
        assert_eq!(counter.bytes, estimate_bytes(opts, &files, &[]));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn instructions_render_raw_text_without_fences() {
        for (instructions, expected) in [
            (
                "Use ```md headings```.\n",
                "Use ```md headings```.\n\nProject Path:",
            ),
            (
                "No trailing newline",
                "No trailing newline\n\nProject Path:",
            ),
            (
                "Line one\n\nLine two\n",
                "Line one\n\nLine two\n\nProject Path:",
            ),
            (
                "Already blank line\n\n",
                "Already blank line\n\nProject Path:",
            ),
            (
                "Multiple blank lines\n\n\n",
                "Multiple blank lines\n\n\nProject Path:",
            ),
        ] {
            let dir = fixture("instructions-raw", &[("a.txt", "hello")]);
            let files = vec![FileEntry {
                path: "a.txt".into(),
                extension: "txt".into(),
                size: 5,
                fence_len: 3,
                xml_escaped_len: 0,
                json_escaped_len: 0,
            }];
            let mut counter = CountingWriter::new(Vec::new());
            let mut warn = Vec::new();
            let opts = RenderOptions {
                root_path: ".",
                absolute_paths: false,
                instructions: Some(instructions),
                format: Format::Md,
                no_files: false,
            };
            render_stream(&dir, opts, &files, &[], &mut counter, &mut warn).unwrap();
            let prompt = String::from_utf8(counter.inner).unwrap();
            assert!(prompt.starts_with(expected), "{prompt}");
            assert_eq!(counter.bytes, estimate_bytes(opts, &files, &[]));
            assert!(prompt.starts_with(&md_prompt_prefix(&root_name("."), Some(instructions))));
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn empty_instructions_add_no_text() {
        assert!(instructions_content(None).is_none());
        assert!(instructions_content(Some("")).is_none());
        assert_eq!(md_prompt_prefix("demo", None), md_prompt_header("demo"));
        assert_eq!(md_prompt_prefix("demo", Some("")), md_prompt_header("demo"));

        let mut out = Vec::new();
        write_instructions_md(&mut out, "").unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn no_files_omits_source_tree_and_matches_estimate() {
        let dir = fixture("no_files", &[("src/main.rs", "fn main() {}\n")]);
        let files = [FileEntry {
            path: "src/main.rs".into(),
            extension: "rs".into(),
            size: 13,
            fence_len: 3,
            xml_escaped_len: 0,
            json_escaped_len: 0,
        }];
        let sections = [DiffSection {
            heading: "Git Staged:",
            content: "diff --git a/x b/x\n",
            language: "diff",
        }];
        let mut opts = ro("/tmp/demo", false);
        opts.no_files = true;
        opts.instructions = Some("Review this.\n");
        let mut counter = CountingWriter::new(Vec::new());
        let mut warn = Vec::new();
        render_stream(&dir, opts, &files, &sections, &mut counter, &mut warn).unwrap();
        let prompt = String::from_utf8(counter.inner).unwrap();
        assert_eq!(counter.bytes, estimate_bytes(opts, &files, &sections));
        assert!(prompt.starts_with("Review this.\n\nProject Path: demo\n\nGit Staged:\n"));
        assert!(!prompt.contains("Source Tree:"));
        assert!(!prompt.contains("fn main()"));
        assert!(prompt.contains("diff --git a/x b/x"));
        assert!(warn.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_files_omits_files_in_xml_and_json_and_matches_estimate() {
        let dir = fixture("no_files_formats", &[("src/main.rs", "fn main() {}\n")]);
        let files = [FileEntry {
            path: "src/main.rs".into(),
            extension: "rs".into(),
            size: 13,
            fence_len: 3,
            xml_escaped_len: 13,
            json_escaped_len: 13,
        }];
        let sections = [DiffSection {
            heading: "Git Staged:",
            content: "diff --git a/x b/x\n",
            language: "diff",
        }];
        for format in [Format::Xml, Format::Json] {
            let mut opts = ro("/tmp/demo", false);
            opts.format = format;
            opts.no_files = true;
            opts.instructions = Some("Review this.\n");
            let mut counter = CountingWriter::new(Vec::new());
            let mut warn = Vec::new();
            render_stream(&dir, opts, &files, &sections, &mut counter, &mut warn).unwrap();
            let prompt = String::from_utf8(counter.inner).unwrap();
            assert_eq!(
                counter.bytes,
                estimate_bytes(opts, &files, &sections),
                "{format:?}"
            );
            assert!(prompt.contains("Review this."), "{format:?}: {prompt}");
            assert!(
                prompt.contains("diff --git a/x b/x"),
                "{format:?}: {prompt}"
            );
            assert!(!prompt.contains("fn main()"), "{format:?}: {prompt}");
            assert!(!prompt.contains("src/main.rs"), "{format:?}: {prompt}");
            match format {
                Format::Xml => assert!(
                    prompt.contains("  <files>\n  </files>\n"),
                    "{format:?}: {prompt}"
                ),
                Format::Json => assert!(
                    prompt.starts_with("[\n") && !prompt.contains("\"path\":"),
                    "{format:?}: {prompt}"
                ),
                Format::Md => unreachable!(),
            }
            assert!(warn.is_empty());
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
