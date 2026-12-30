//! `-O` overwrite guard: prevents the output file from clobbering a scanned
//! source file or recursively packing its own previous output into the next
//! prompt, and excludes the `--instructions` file from the scanned body.
//!
//! Depends on [`crate::cli`], [`crate::reader`] and [`crate::render`] for the
//! format signatures; invoked by `main.rs` before rendering.

use std::fs::File;
use std::io;
use std::path::Path;

use crate::cli;
use crate::reader;
use crate::render;

/// Maximum prefix scanned when recognizing a previously generated prompt.
const PROMPT_SIGNATURE_SCAN_BYTES: usize = 1024 * 1024;

/// Resolve `target` even when the file does not exist yet by canonicalizing its
/// parent directory, so it can be compared with the canonicalized scan root.
pub(crate) fn absolute_path(target: &str) -> std::path::PathBuf {
    let path = Path::new(target);
    if let Ok(abs) = std::fs::canonicalize(path) {
        return abs;
    }
    if let Some(parent) = path.parent()
        && let Ok(abs_parent) = std::fs::canonicalize(parent)
    {
        return abs_parent.join(path.file_name().unwrap_or_default());
    }
    std::env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join(path)
}

/// An existing file is treated as a previously generated prompt only when its
/// header matches the exact layout emitted by the renderers for this root:
/// Markdown must match either the tree layout (with a closed Source Tree) or
/// the `--no-files` layout (instructions/Project Path followed only by known
/// git section headings). A bare `Project Path: ` prefix is not enough: a
/// source file starting with that text must never be clobbered. The
/// signatures come from the renderer's single source of truth so the guard
/// cannot drift from the real output.
fn no_tree_md_prompt_tail(rest: &str) -> bool {
    if rest.is_empty() {
        return true;
    }
    let Some((heading, tail)) = rest.split_once('\n') else {
        return false;
    };
    let known_heading = matches!(heading, "Git Staged:" | "Git Unstaged:")
        || ((heading.starts_with("Git Diff between Branches (")
            || heading.starts_with("Git Log between Branches ("))
            && heading.ends_with("):"));
    known_heading && tail.starts_with("\n```")
}

fn looks_like_generated_prompt(
    path: &Path,
    root_path: &str,
    format: cli::Format,
    instructions: Option<&str>,
) -> bool {
    use std::io::Read;
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut buf = vec![0u8; PROMPT_SIGNATURE_SCAN_BYTES];
    let mut read = 0;
    while read < buf.len() {
        match file.read(&mut buf[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    }
    let text = String::from_utf8_lossy(&buf[..read]);
    match format {
        cli::Format::Md => {
            let project_name = render::root_name(root_path);
            let tree_prefix = render::md_prompt_prefix(&project_name, instructions);
            let no_tree_prefix = render::md_prompt_prefix_no_tree(&project_name, instructions);
            (text.starts_with(&tree_prefix) && text[tree_prefix.len()..].contains("\n```\n\n"))
                || (text.starts_with(&no_tree_prefix)
                    && no_tree_md_prompt_tail(&text[no_tree_prefix.len()..]))
        }
        cli::Format::Xml => {
            let header = render::xml_prompt_header(&render::root_name(root_path));
            text.starts_with(&header) && text[header.len()..].contains("</project>\n")
        }
        cli::Format::Json => {
            render::json_prompt_starts_with(&text) && text.contains(render::JSON_BODY_MARKER)
        }
    }
}

/// Relative slash-separated path of `target` inside `root_path`, if any.
fn relative_inside_root(target: &str, root_path: &str) -> Option<String> {
    let root_abs = render::canonical_or_joined(root_path);
    let target_abs = absolute_path(target);
    let rel = target_abs.strip_prefix(&root_abs).ok()?;
    Some(rel.to_string_lossy().replace('\\', "/"))
}

/// Prevent `-O` from clobbering a scanned source file or recursively packing
/// its own previous output into the next prompt.
pub(crate) fn guard_output_file(
    out: &str,
    root_path: &str,
    format: cli::Format,
    instructions: Option<&str>,
    mut files: Vec<reader::FileEntry>,
) -> Result<Vec<reader::FileEntry>, u8> {
    let out_abs = absolute_path(out);
    let Some(rel) = relative_inside_root(out, root_path) else {
        return Ok(files);
    };
    if files.iter().any(|file| file.path == rel)
        && !looks_like_generated_prompt(&out_abs, root_path, format, instructions)
    {
        eprintln!("error: output file '{out}' would overwrite a file included from '{root_path}'");
        return Err(1);
    }
    let before = files.len();
    files.retain(|file| file.path != rel);
    if files.len() != before || out_abs.exists() {
        eprintln!("warning: excluding output file '{out}' from the prompt");
    }
    Ok(files)
}

/// Exclude the `--instructions` file from the scanned body when it lives inside
/// `root_path`, so its content appears only as the raw instructions text at the
/// start of the prompt.
pub(crate) fn exclude_instructions_file(
    instructions: &str,
    root_path: &str,
    mut files: Vec<reader::FileEntry>,
) -> Vec<reader::FileEntry> {
    let Some(rel) = relative_inside_root(instructions, root_path) else {
        return files;
    };
    let before = files.len();
    files.retain(|file| file.path != rel);
    if files.len() != before || absolute_path(instructions).exists() {
        eprintln!("warning: excluding instructions file '{instructions}' from the prompt");
    }
    files
}
