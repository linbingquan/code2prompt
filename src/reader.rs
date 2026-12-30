//! Turn a filesystem path into a prompt [`FileEntry`].
//!
//! Owns size limiting, binary detection and language hints so the walker only
//! has to decide which paths to visit. Depends on [`crate::binary`],
//! [`crate::escape`], [`crate::skip`] and [`crate::utils`].
//!
//! Moving this out of `walker.rs` removed the `walker <-> render` cycle:
//! callers get `Result<FileEntry, ReadSkip>` so they can render warnings or
//! structured skip reasons. The escaped lengths are computed only when
//! `estimate_lengths` is set (`--dry-run`); normal runs leave them zeroed
//! because renderers recompute fences from streamed content.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use crate::binary::{is_binary, shebang_language};
use crate::skip::SkipReason;
use crate::utils::fence_for;

pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

const MAX_LANG_LEN: usize = 16;

/// Sanitized fence language: always valid UTF-8 by construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Language(String);

impl Language {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for Language {
    fn from(value: &str) -> Self {
        let mut lang = String::with_capacity(value.len().min(MAX_LANG_LEN));
        for c in value.chars().take(MAX_LANG_LEN) {
            lang.push(
                if c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '#' | '.') {
                    c
                } else {
                    '_'
                },
            );
        }
        Self(lang)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub extension: Language,
    /// Size observed while walking; lets dry-run estimate the prompt size
    /// without reading file contents again.
    pub size: u64,
    /// Fence length needed for this file's content, computed from the same
    /// walk-time read so dry-run estimates account for embedded backticks.
    pub fence_len: usize,
    /// Escaped content lengths for XML and JSON output, computed from the same
    /// walk-time read so `--dry-run` estimates stay exact for every format.
    pub xml_escaped_len: usize,
    pub json_escaped_len: usize,
}

impl FileEntry {
    /// True when this entry was read with `estimate_lengths = true` (the
    /// `--dry-run` walk), so the fence and escaped-length fields are filled.
    /// A computed fence length is always at least 3, so zero means the lengths
    /// were intentionally left unset for a normal render.
    pub fn has_estimated_lengths(&self) -> bool {
        self.fence_len >= 3
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadSkip {
    TooLarge(u64),
    Binary,
    Unreadable(String),
}

impl ReadSkip {
    pub fn reason(&self) -> SkipReason {
        match self {
            Self::TooLarge(limit) => SkipReason::TooLarge(*limit),
            Self::Binary => SkipReason::Binary,
            Self::Unreadable(msg) => SkipReason::Unreadable(msg.clone()),
        }
    }
}

/// Read a regular file up to `MAX_FILE_BYTES + 1` bytes. Returns `TooLarge`
/// when the file exceeds the limit and `Binary` when any part of its content
/// looks binary (not just the first 8 KiB).
///
/// `estimate_lengths` selects walk-mode behavior. When true (only for
/// `--dry-run`), the fence and escaped-content lengths are computed from this
/// read so size estimates never need a second pass. When false, the lengths
/// are left zeroed: the renderers recompute fences from the content they
/// stream and dry-run estimates are not consulted, so computing them here
/// would be three full-content scans of wasted work per file.
pub fn read_entry(path: &Path, rel: &str, estimate_lengths: bool) -> Result<FileEntry, ReadSkip> {
    // Reject oversized files before opening, so an unreadable huge file is
    // still reported as TooLarge rather than Unreadable.
    if let Ok(meta) = path.metadata()
        && meta.len() > MAX_FILE_BYTES
    {
        return Err(ReadSkip::TooLarge(MAX_FILE_BYTES));
    }
    let mut file = File::open(path).map_err(|err| ReadSkip::Unreadable(err.to_string()))?;
    let size = file
        .metadata()
        .map_err(|err| ReadSkip::Unreadable(err.to_string()))?
        .len();
    if size > MAX_FILE_BYTES {
        return Err(ReadSkip::TooLarge(MAX_FILE_BYTES));
    }
    let mut content = Vec::with_capacity(size.min(64 * 1024) as usize);
    io::Read::take(&mut file, MAX_FILE_BYTES + 1)
        .read_to_end(&mut content)
        .map_err(|err| ReadSkip::Unreadable(err.to_string()))?;
    if content.len() as u64 > MAX_FILE_BYTES {
        return Err(ReadSkip::TooLarge(MAX_FILE_BYTES));
    }
    if is_binary(&content) {
        return Err(ReadSkip::Binary);
    }
    let language = Path::new(rel)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(std::borrow::Cow::Borrowed)
        .unwrap_or_else(|| shebang_language(&content));
    let language = if language.is_empty() {
        std::borrow::Cow::Borrowed("txt")
    } else {
        language
    };
    let (fence_len, xml_escaped_len, json_escaped_len) = if estimate_lengths {
        (
            fence_for(&content),
            crate::escape::xml_escaped_len(&content),
            crate::escape::json_escaped_len(&content),
        )
    } else {
        (0, 0, 0)
    };
    Ok(FileEntry {
        path: rel.to_owned(),
        extension: Language::from(language.as_ref()),
        size,
        fence_len,
        xml_escaped_len,
        json_escaped_len,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn read_entry_rejects_nul_past_8kib() {
        let dir = std::env::temp_dir().join(format!("code2prompt-read-{}-nul", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("late-nul.bin");
        let mut data = vec![b'a'; 8192 + 64];
        data[8192] = 0;
        fs::write(&path, &data).unwrap();
        assert_eq!(
            read_entry(&path, "late-nul.bin", true).unwrap_err(),
            ReadSkip::Binary
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn estimate_lengths_flag_controls_walk_time_lengths() {
        let dir =
            std::env::temp_dir().join(format!("code2prompt-read-{}-lengths", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        let content = "hello <&>\n";
        fs::write(&path, content).unwrap();

        let estimated = read_entry(&path, "a.txt", true).unwrap();
        assert!(estimated.has_estimated_lengths());
        assert_eq!(estimated.fence_len, fence_for(content.as_bytes()));
        assert_eq!(
            estimated.xml_escaped_len,
            crate::escape::xml_escaped_len(content.as_bytes())
        );
        assert_eq!(
            estimated.json_escaped_len,
            crate::escape::json_escaped_len(content.as_bytes())
        );

        let lean = read_entry(&path, "a.txt", false).unwrap();
        assert!(!lean.has_estimated_lengths());
        assert_eq!(
            (lean.fence_len, lean.xml_escaped_len, lean.json_escaped_len),
            (0, 0, 0)
        );
        assert_eq!(lean.size, estimated.size);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn language_sanitizes_and_truncates_to_valid_utf8() {
        assert_eq!(Language::from("rust").as_str(), "rust");
        assert_eq!(Language::from("c++#.").as_str(), "c++#.");
        assert_eq!(Language::from("a b/c").as_str(), "a_b_c");
        assert_eq!(Language::from("中文").as_str(), "__");
        assert_eq!(
            Language::from("abcdefghijklmnopqrst").as_str(),
            "abcdefghijklmnop"
        );
    }
}
