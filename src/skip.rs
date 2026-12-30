//! Structured reasons why a path is excluded from the prompt.
//!
//! Defines `SkipReason` and `IgnoreMatch`, the structured reasons a path can
//! be excluded, plus their category labels and human-readable descriptions.
//! Shared vocabulary between [`crate::filter`], [`crate::ignore`],
//! [`crate::walker`] and [`crate::dryrun`]; has no dependencies of its own.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IgnoreSource {
    Gitignore,
    InfoExclude,
}

impl IgnoreSource {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Gitignore => ".gitignore",
            Self::InfoExclude => ".git/info/exclude",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoreMatch {
    /// Display name of the rule file relative to `PATH`, e.g.
    /// `<root>/.gitignore`, `docs/.gitignore` or `../.gitignore`.
    pub file: String,
    pub source: IgnoreSource,
    pub line: usize,
    pub raw: String,
    /// Set when an ignored ancestor directory caused this skip, holding that
    /// ancestor's relative path.
    pub via_ancestor: Option<String>,
}

impl IgnoreMatch {
    pub fn detail(&self) -> String {
        let mut text = format!(
            "{} {}:{}: {}",
            self.source.label(),
            self.file,
            self.line,
            self.raw
        );
        if let Some(ancestor) = &self.via_ancestor {
            text.push_str(&format!(" (via '{ancestor}')"));
        }
        text
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    GitDir,
    Ignored(IgnoreMatch),
    Excluded(String),
    NotIncluded,
    Hidden,
    BuildDir,
    LockOrMinified,
    NotChanged,
    Symlink,
    Binary,
    TooLarge(u64),
    Unreadable(String),
    NonUtf8,
}

impl SkipReason {
    /// Short category key for the dry-run summary counter.
    pub fn category(&self) -> &'static str {
        match self {
            Self::GitDir => ".git",
            Self::Ignored(_) => ".gitignore",
            Self::Excluded(_) => "-e",
            Self::NotIncluded => "-i",
            Self::Hidden => "hidden",
            Self::BuildDir => "build-dir",
            Self::LockOrMinified => "lock/minified",
            Self::NotChanged => "unchanged",
            Self::Symlink => "symlink",
            Self::Binary => "binary",
            Self::TooLarge(_) => "size",
            Self::Unreadable(_) => "unreadable",
            Self::NonUtf8 => "non-utf8",
        }
    }

    /// Human-readable explanation for a dry-run skip line.
    pub fn detail(&self) -> String {
        match self {
            Self::GitDir => ".git".to_string(),
            Self::Ignored(m) => m.detail(),
            Self::Excluded(pattern) => format!("-e ({pattern})"),
            Self::NotIncluded => "-i".to_string(),
            Self::Hidden => "hidden".to_string(),
            Self::BuildDir => "build-dir".to_string(),
            Self::LockOrMinified => "lock/minified".to_string(),
            Self::NotChanged => "not in git diff".to_string(),
            Self::Symlink => "symlink".to_string(),
            Self::Binary => "binary".to_string(),
            Self::TooLarge(limit) => format!(">{} MiB", limit / (1024 * 1024)),
            Self::Unreadable(msg) => format!("unreadable: {msg}"),
            Self::NonUtf8 => "non-UTF-8 name".to_string(),
        }
    }
}
