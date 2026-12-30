//! Command-line parsing: declarative option table, usage text and pattern
//! collection.
//!
//! Every option is defined once in [`SPECS`] (long/short spelling, value
//! requirement, setter); the parse loop dispatches `--opt=v`, `--opt v`,
//! `-o=v`, `-ov` and `-o v` generically from that table. Only the bare `A B`
//! form of the git range options stays special-cased because it consumes a
//! second argv token. Depends on [`crate::braces`] and [`crate::glob`] for
//! pattern preparation; no other module parses argv.

use std::io::{self, Write};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchDiff {
    pub from: String,
    pub to: String,
}

impl BranchDiff {
    pub fn spec(&self) -> String {
        format!("{}..{}", self.from, self.to)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitSection {
    Staged,
    Unstaged,
    BranchDiff(BranchDiff),
    BranchLog(BranchDiff),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    #[default]
    Md,
    Xml,
    Json,
}

impl Format {
    pub fn parse(value: &str) -> Result<Self, ParseError> {
        match value {
            "md" => Ok(Self::Md),
            "xml" => Ok(Self::Xml),
            "json" => Ok(Self::Json),
            other => Err(ParseError::InvalidArguments(format!(
                "unsupported format '{other}' for '--format' (expected md, xml or json)"
            ))),
        }
    }
}

impl Shell {
    pub fn parse(value: &str) -> Result<Self, ParseError> {
        match value {
            "bash" => Ok(Self::Bash),
            "zsh" => Ok(Self::Zsh),
            "fish" => Ok(Self::Fish),
            other => Err(ParseError::InvalidArguments(format!(
                "unsupported shell '{other}' for '--completions' (expected bash, zsh or fish)"
            ))),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub path: String,
    pub includes: Vec<String>,
    pub excludes: Vec<String>,
    pub output_file: Option<String>,
    pub instructions_file: Option<String>,
    pub clipboard: bool,
    pub git_sections: Vec<GitSection>,
    pub only_changed: bool,
    pub no_files: bool,
    pub hidden: bool,
    pub no_ignore: bool,
    pub absolute_paths: bool,
    pub format: Format,
    pub dry_run: bool,
    pub completions: Option<Shell>,
    pub help: bool,
    pub version: bool,
}

impl Options {
    pub fn new() -> Self {
        Self {
            path: ".".to_string(),
            ..Self::default()
        }
    }

    /// `--only-changed` narrows the file scan to git diff output, so it needs
    /// at least one option that produces a diff (not just a commit log).
    pub fn validate(&self) -> Result<(), ParseError> {
        if self.only_changed
            && !self.git_sections.iter().any(|section| {
                matches!(
                    section,
                    GitSection::Staged | GitSection::Unstaged | GitSection::BranchDiff(_)
                )
            })
        {
            return Err(ParseError::InvalidArguments(
                "--only-changed requires --staged, --unstaged or --git-diff-branch".to_string(),
            ));
        }
        if self.no_files {
            if self.only_changed {
                return Err(ParseError::InvalidArguments(
                    "--no-files cannot be combined with --only-changed".to_string(),
                ));
            }
            if self.git_sections.is_empty() && self.instructions_file.is_none() {
                return Err(ParseError::InvalidArguments(
                    "--no-files requires a git diff/log option or --instructions".to_string(),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    MissingArgument(String),
    InvalidArguments(String),
}

#[optimize(size)]
pub fn print_usage(w: &mut impl Write) -> io::Result<()> {
    w.write_all(
        br#"Usage: code2prompt [PATH] [options]

Convert a codebase into a single prompt for LLMs.

Arguments:
  PATH                         Directory to analyze (default: .)

File Selection:
  -i, --include PATTERN        Include files matching glob (repeatable)
  -e, --exclude PATTERN        Exclude files matching glob (repeatable)
      --hidden                 Include hidden files and directories
      --no-ignore              Skip .gitignore rules
      --no-files               Skip source file scanning; emit only git sections and --instructions
      --only-changed           Limit scanned files to those in git diff(s)

Git Integration:
      --staged                 Include staged git diff (alias: --diff)
      --unstage                Include unstaged git diff
      --git-diff-branch A..B   Include diff between two revisions
      --git-log-branch A..B    Include commit log between two revisions

Output Control:
  -O, --output-file FILE       Write prompt to FILE instead of stdout
      --instructions FILE      Prepend FILE contents to the prompt
  -c, --clipboard              Copy prompt to system clipboard
      --absolute-paths         Use absolute paths in file headers
      --format FORMAT          Output format: md (default), xml or json
      --dry-run                Show scan report without writing output

General:
      --completions SHELL      Print shell completion script (bash, zsh, fish)
  -h, --help                   Show this help
  -V, --version                Show version

Notes:
  - Patterns without '/' match file names at any depth; exclude wins over include.
  - See README.md for pattern syntax, git options and advanced behaviors.
"#,
    )
}

fn add_patterns(list: &mut Vec<String>, value: &str, option: &str) -> Result<(), ParseError> {
    let before = list.len();
    for raw in crate::braces::split_commas(value) {
        let chunk = raw.trim_matches([' ', '\t']);
        let expanded = crate::braces::expand(chunk).map_err(|_| {
            ParseError::InvalidArguments(format!("too many brace expansions for '{option}'"))
        })?;
        for pattern in expanded {
            let normalized = crate::glob::normalize_pattern(pattern.trim_matches([' ', '\t']));
            if !normalized.is_empty() {
                list.push(normalized);
            }
        }
    }
    if list.len() == before {
        return Err(ParseError::InvalidArguments(format!(
            "empty pattern for '{option}'"
        )));
    }
    Ok(())
}

fn validate_rev(rev: &str, option: &str) -> Result<(), ParseError> {
    if rev.is_empty()
        || rev.starts_with('-')
        || rev.contains("..")
        || rev.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(ParseError::InvalidArguments(format!(
            "invalid revision '{rev}' for '{option}'"
        )));
    }
    Ok(())
}

fn parse_branch_diff_range(value: &str, option: &str) -> Result<BranchDiff, ParseError> {
    if value.contains("...") {
        return Err(ParseError::InvalidArguments(format!(
            "three-dot range is not supported for '{option}'; use 'A..B'"
        )));
    }
    let (from, to) = value.split_once("..").ok_or_else(|| {
        ParseError::InvalidArguments(format!("expected 'A..B' for '{option}', got '{value}'"))
    })?;
    validate_rev(from, option)?;
    validate_rev(to, option)?;
    Ok(BranchDiff {
        from: from.to_string(),
        to: to.to_string(),
    })
}

fn is_help_or_version(arg: &str) -> bool {
    matches!(arg, "-h" | "--help" | "-V" | "--version")
}

/// Parses `option` (`--git-diff-branch` or `--git-log-branch`) starting at `i`,
/// returning the spec and the number of following tokens consumed.
/// `(None, 0)` means `first` itself is a help/version flag and must not be
/// consumed: the main loop's `i += 1` lands directly on it. `(None, 1)` means
/// the second token is such a flag, so the first (already validated) is
/// consumed before the loop advances to it.
fn parse_branch_diff_arg(
    argv: &[String],
    i: usize,
    option: &str,
) -> Result<(Option<BranchDiff>, usize), ParseError> {
    let first = argv
        .get(i + 1)
        .map(String::as_str)
        .ok_or_else(|| ParseError::MissingArgument(option.to_string()))?;
    if is_help_or_version(first) {
        return Ok((None, 0));
    }
    if first.contains("..") {
        return Ok((Some(parse_branch_diff_range(first, option)?), 1));
    }
    validate_rev(first, option)?;
    let second = argv
        .get(i + 2)
        .map(String::as_str)
        .ok_or_else(|| ParseError::MissingArgument(format!("{option} <from> <to>")))?;
    if is_help_or_version(second) {
        return Ok((None, 1));
    }
    validate_rev(second, option)?;
    if let Some(third) = argv.get(i + 3).map(String::as_str)
        && !third.starts_with('-')
    {
        return Err(ParseError::InvalidArguments(format!(
            "unexpected argument '{third}'; in the 'A B' form, put PATH before '{option}' or after '--'"
        )));
    }
    Ok((
        Some(BranchDiff {
            from: first.to_string(),
            to: second.to_string(),
        }),
        2,
    ))
}

/// How an option records its argument. Flags take no value; value options
/// accept `--opt=v`, `--opt v`, `-o v`, `-o=v` and `-ov`. Keeping the two
/// setter types separate makes it impossible for a table row to pair a value
/// option with a setter that ignores values.
type FlagSetter = fn(&mut Options);

type ValueSetter = fn(&mut Options, value: &str, label: &str) -> Result<(), ParseError>;

#[derive(Clone, Copy)]
enum Action {
    Flag(FlagSetter),
    Value(ValueSetter),
}

/// One CLI option: its long/short spellings, whether it takes a value, and
/// how to record it. Adding an option means adding one row here plus usage
/// text; the parse loop, `=`/attached/space forms and error labels all come
/// from the table instead of a hand-written branch per option.
struct OptSpec {
    long: &'static str,
    short: Option<&'static str>,
    action: Action,
}

fn set_help(opts: &mut Options) {
    opts.help = true;
}

fn set_version(opts: &mut Options) {
    opts.version = true;
}

fn set_clipboard(opts: &mut Options) {
    opts.clipboard = true;
}

fn set_staged(opts: &mut Options) {
    if !opts.git_sections.contains(&GitSection::Staged) {
        opts.git_sections.push(GitSection::Staged);
    }
}

fn set_unstaged(opts: &mut Options) {
    if !opts.git_sections.contains(&GitSection::Unstaged) {
        opts.git_sections.push(GitSection::Unstaged);
    }
}

fn set_only_changed(opts: &mut Options) {
    opts.only_changed = true;
}

fn set_hidden(opts: &mut Options) {
    opts.hidden = true;
}

fn set_no_ignore(opts: &mut Options) {
    opts.no_ignore = true;
}

fn set_no_files(opts: &mut Options) {
    opts.no_files = true;
}

fn set_absolute_paths(opts: &mut Options) {
    opts.absolute_paths = true;
}

fn set_dry_run(opts: &mut Options) {
    opts.dry_run = true;
}

fn set_include(opts: &mut Options, value: &str, label: &str) -> Result<(), ParseError> {
    add_patterns(&mut opts.includes, value, label)
}

fn set_exclude(opts: &mut Options, value: &str, label: &str) -> Result<(), ParseError> {
    add_patterns(&mut opts.excludes, value, label)
}

fn set_output_file(opts: &mut Options, value: &str, label: &str) -> Result<(), ParseError> {
    if value.is_empty() {
        return Err(ParseError::InvalidArguments(format!(
            "empty value for '{label}'"
        )));
    }
    opts.output_file = Some(value.to_string());
    Ok(())
}

fn set_instructions(opts: &mut Options, value: &str, label: &str) -> Result<(), ParseError> {
    if value.is_empty() {
        return Err(ParseError::InvalidArguments(format!(
            "empty value for '{label}'"
        )));
    }
    opts.instructions_file = Some(value.to_string());
    Ok(())
}

fn set_format(opts: &mut Options, value: &str, _: &str) -> Result<(), ParseError> {
    opts.format = Format::parse(value)?;
    Ok(())
}

fn set_completions(opts: &mut Options, value: &str, _: &str) -> Result<(), ParseError> {
    opts.completions = Some(Shell::parse(value)?);
    Ok(())
}

fn set_git_diff_range(opts: &mut Options, value: &str, label: &str) -> Result<(), ParseError> {
    let range = parse_branch_diff_range(value, label)?;
    opts.git_sections.push(GitSection::BranchDiff(range));
    Ok(())
}

fn set_git_log_range(opts: &mut Options, value: &str, label: &str) -> Result<(), ParseError> {
    let range = parse_branch_diff_range(value, label)?;
    opts.git_sections.push(GitSection::BranchLog(range));
    Ok(())
}

const SPECS: &[OptSpec] = &[
    OptSpec {
        long: "--help",
        short: Some("-h"),
        action: Action::Flag(set_help),
    },
    OptSpec {
        long: "--version",
        short: Some("-V"),
        action: Action::Flag(set_version),
    },
    OptSpec {
        long: "--clipboard",
        short: Some("-c"),
        action: Action::Flag(set_clipboard),
    },
    OptSpec {
        long: "--staged",
        short: None,
        action: Action::Flag(set_staged),
    },
    OptSpec {
        long: "--diff",
        short: None,
        action: Action::Flag(set_staged),
    },
    OptSpec {
        long: "--unstaged",
        short: None,
        action: Action::Flag(set_unstaged),
    },
    OptSpec {
        long: "--git-diff-branch",
        short: None,
        action: Action::Value(set_git_diff_range),
    },
    OptSpec {
        long: "--git-log-branch",
        short: None,
        action: Action::Value(set_git_log_range),
    },
    OptSpec {
        long: "--only-changed",
        short: None,
        action: Action::Flag(set_only_changed),
    },
    OptSpec {
        long: "--hidden",
        short: None,
        action: Action::Flag(set_hidden),
    },
    OptSpec {
        long: "--no-ignore",
        short: None,
        action: Action::Flag(set_no_ignore),
    },
    OptSpec {
        long: "--no-files",
        short: None,
        action: Action::Flag(set_no_files),
    },
    OptSpec {
        long: "--absolute-paths",
        short: None,
        action: Action::Flag(set_absolute_paths),
    },
    OptSpec {
        long: "--include",
        short: Some("-i"),
        action: Action::Value(set_include),
    },
    OptSpec {
        long: "--exclude",
        short: Some("-e"),
        action: Action::Value(set_exclude),
    },
    OptSpec {
        long: "--output-file",
        short: Some("-O"),
        action: Action::Value(set_output_file),
    },
    OptSpec {
        long: "--instructions",
        short: None,
        action: Action::Value(set_instructions),
    },
    OptSpec {
        long: "--format",
        short: None,
        action: Action::Value(set_format),
    },
    OptSpec {
        long: "--dry-run",
        short: None,
        action: Action::Flag(set_dry_run),
    },
    OptSpec {
        long: "--completions",
        short: None,
        action: Action::Value(set_completions),
    },
];

pub fn parse(argv: &[String]) -> Result<Options, ParseError> {
    let mut opts = Options::new();
    // Help and version take precedence before `--` so an incomplete or
    // unknown option never prevents the user from seeing usage information.
    for arg in argv.iter().skip(1).take_while(|a| a.as_str() != "--") {
        match arg.as_str() {
            "-h" | "--help" => opts.help = true,
            "-V" | "--version" => opts.version = true,
            _ => {}
        }
    }
    if opts.help || opts.version {
        return Ok(opts);
    }
    let mut i = 1;
    let mut positional_seen = false;

    while i < argv.len() {
        let arg = argv[i].as_str();
        if arg == "--" {
            i += 1;
            while i < argv.len() {
                if !positional_seen {
                    opts.path = argv[i].clone();
                    positional_seen = true;
                } else {
                    return Err(ParseError::InvalidArguments(format!(
                        "unexpected argument '{}'",
                        argv[i]
                    )));
                }
                i += 1;
            }
            break;
        }
        // The two git range options accept a second revision token in their
        // bare form (`A B` as well as `A..B`), so that form consumes one or
        // two following argv tokens and is handled before the generic table.
        if arg == "--git-diff-branch" || arg == "--git-log-branch" {
            let (range, consumed) = parse_branch_diff_arg(argv, i, arg)?;
            if let Some(range) = range {
                opts.git_sections.push(if arg == "--git-diff-branch" {
                    GitSection::BranchDiff(range)
                } else {
                    GitSection::BranchLog(range)
                });
            }
            i += consumed + 1;
            continue;
        }
        if let Some(rest) = arg.strip_prefix("--") {
            let (name, eq_value) = match rest.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (rest, None),
            };
            if let Some(spec) = SPECS.iter().find(|spec| &spec.long[2..] == name) {
                match spec.action {
                    Action::Flag(set) => {
                        if eq_value.is_some() {
                            return Err(ParseError::InvalidArguments(format!(
                                "unknown option '{arg}'"
                            )));
                        }
                        set(&mut opts);
                    }
                    Action::Value(set) => {
                        let value = match eq_value {
                            Some(value) => value,
                            None => next_arg(argv, i, spec.long)?,
                        };
                        set(&mut opts, value, spec.long)?;
                        if eq_value.is_none() {
                            i += 1;
                        }
                    }
                }
                i += 1;
                continue;
            }
            return Err(ParseError::InvalidArguments(format!(
                "unknown option '{arg}'"
            )));
        }
        if arg.starts_with('-') && arg.len() > 1 {
            if let Some(spec) = SPECS.iter().find(|spec| spec.short == Some(arg)) {
                match spec.action {
                    Action::Flag(set) => set(&mut opts),
                    Action::Value(set) => {
                        let value = next_arg(argv, i, arg)?;
                        set(&mut opts, value, arg)?;
                        i += 1;
                    }
                }
                i += 1;
                continue;
            }
            let body = &arg[1..];
            let attached = SPECS.iter().find_map(|spec| match spec.action {
                Action::Value(set)
                    if spec
                        .short
                        .is_some_and(|short| short.as_bytes()[1] == body.as_bytes()[0]) =>
                {
                    Some((set, spec.short.unwrap_or_default()))
                }
                _ => None,
            });
            if let Some((set, short)) = attached {
                let rest = &body[1..];
                let value = rest.strip_prefix('=').unwrap_or(rest);
                set(&mut opts, value, short)?;
                i += 1;
                continue;
            }
            return Err(ParseError::InvalidArguments(format!(
                "unknown option '{arg}'"
            )));
        }
        if !positional_seen {
            opts.path = arg.to_string();
            positional_seen = true;
        } else {
            return Err(ParseError::InvalidArguments(format!(
                "unexpected argument '{arg}'"
            )));
        }
        i += 1;
    }
    opts.validate()?;
    Ok(opts)
}

fn long_form(option: &str) -> &str {
    match option {
        "-i" | "--include" => "--include",
        "-e" | "--exclude" => "--exclude",
        "-O" | "--output-file" => "--output-file",
        "--instructions" => "--instructions",
        "--completions" => "--completions",
        other => other,
    }
}

fn next_arg<'a>(argv: &'a [String], i: usize, option: &str) -> Result<&'a str, ParseError> {
    let value = argv
        .get(i + 1)
        .map(String::as_str)
        .ok_or_else(|| ParseError::MissingArgument(option.to_string()))?;
    // Refuse to swallow another option as this one's value. A value that
    // starts with a dash can only be passed with the = form, so say so.
    if value.starts_with('-') && value.len() > 1 {
        return Err(ParseError::InvalidArguments(format!(
            "'{value}' looks like an option; to pass it as a value, use {}={value}",
            long_form(option)
        )));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    fn parse_ok(argv: &[&str]) -> Options {
        let mut full = vec!["code2prompt"];
        full.extend_from_slice(argv);
        parse(&args(&full)).unwrap_or_else(|err| panic!("{argv:?} failed: {err:?}"))
    }

    fn parse_err(argv: &[&str]) -> ParseError {
        let mut full = vec!["code2prompt"];
        full.extend_from_slice(argv);
        parse(&args(&full)).unwrap_err()
    }

    fn range(from: &str, to: &str) -> BranchDiff {
        BranchDiff {
            from: from.to_string(),
            to: to.to_string(),
        }
    }

    #[test]
    fn parse_options_matrix() {
        let cases: &[(&[&str], Options)] = &[
            (&[], Options::new()),
            (
                &[".", "-c"],
                Options {
                    clipboard: true,
                    ..Options::new()
                },
            ),
            (
                &["-c", "--include", "*.rs, *.toml"],
                Options {
                    clipboard: true,
                    includes: vec!["*.rs".into(), "*.toml".into()],
                    ..Options::new()
                },
            ),
            (
                &[".", "--hidden", "--diff", "-i", "src/main.rs"],
                Options {
                    hidden: true,
                    git_sections: vec![GitSection::Staged],
                    includes: vec!["src/main.rs".into()],
                    ..Options::new()
                },
            ),
            (
                &["--absolute-paths", "src"],
                Options {
                    absolute_paths: true,
                    path: "src".into(),
                    ..Options::new()
                },
            ),
            (
                &["--", "-weird-dir"],
                Options {
                    path: "-weird-dir".into(),
                    ..Options::new()
                },
            ),
            (
                &[
                    "--include=*.rs,*.toml",
                    "--exclude=target/**",
                    "--output-file=out.md",
                ],
                Options {
                    includes: vec!["*.rs".into(), "*.toml".into()],
                    excludes: vec!["target/**".into()],
                    output_file: Some("out.md".into()),
                    ..Options::new()
                },
            ),
            (
                &[
                    "-i=*.rs,*.toml",
                    "-i*.md",
                    "-e=*.log",
                    "-e*.tmp",
                    "-O=out.md",
                ],
                Options {
                    includes: vec!["*.rs".into(), "*.toml".into(), "*.md".into()],
                    excludes: vec!["*.log".into(), "*.tmp".into()],
                    output_file: Some("out.md".into()),
                    ..Options::new()
                },
            ),
            (
                &["-Oattached.md"],
                Options {
                    output_file: Some("attached.md".into()),
                    ..Options::new()
                },
            ),
            (
                &["--instructions", "prompt.txt"],
                Options {
                    instructions_file: Some("prompt.txt".into()),
                    ..Options::new()
                },
            ),
            (
                &["--instructions=rules.md"],
                Options {
                    instructions_file: Some("rules.md".into()),
                    ..Options::new()
                },
            ),
            (
                &["--no-ignore"],
                Options {
                    no_ignore: true,
                    ..Options::new()
                },
            ),
            (
                &["--dry-run"],
                Options {
                    dry_run: true,
                    ..Options::new()
                },
            ),
            (
                &[
                    "-i",
                    "*.{rs,toml},*.{md,txt}",
                    "-e",
                    "src/{a,b/{c,d}}/*.tmp",
                ],
                Options {
                    includes: vec![
                        "*.rs".into(),
                        "*.toml".into(),
                        "*.md".into(),
                        "*.txt".into(),
                    ],
                    excludes: vec![
                        "src/a/*.tmp".into(),
                        "src/b/c/*.tmp".into(),
                        "src/b/d/*.tmp".into(),
                    ],
                    ..Options::new()
                },
            ),
            (
                &[r"-i\{a,b\}"],
                Options {
                    includes: vec!["{a,b}".into()],
                    ..Options::new()
                },
            ),
            (
                &["--include=*.{rs, toml}"],
                Options {
                    includes: vec!["*.rs".into(), "*.toml".into()],
                    ..Options::new()
                },
            ),
            (
                &["--include=-weird.rs"],
                Options {
                    includes: vec!["-weird.rs".into()],
                    ..Options::new()
                },
            ),
            (
                &["/repo", "--git-diff-branch", "main", "dev"],
                Options {
                    path: "/repo".into(),
                    git_sections: vec![GitSection::BranchDiff(range("main", "dev"))],
                    ..Options::new()
                },
            ),
            (
                &["--git-diff-branch", "main..dev", "/repo"],
                Options {
                    path: "/repo".into(),
                    git_sections: vec![GitSection::BranchDiff(range("main", "dev"))],
                    ..Options::new()
                },
            ),
            (
                &["--git-diff-branch", "main", "dev", "--", "/repo"],
                Options {
                    path: "/repo".into(),
                    git_sections: vec![GitSection::BranchDiff(range("main", "dev"))],
                    ..Options::new()
                },
            ),
            (
                &["/repo", "--git-log-branch", "main", "dev"],
                Options {
                    path: "/repo".into(),
                    git_sections: vec![GitSection::BranchLog(range("main", "dev"))],
                    ..Options::new()
                },
            ),
            (
                &["--git-log-branch", "main..dev", "/repo"],
                Options {
                    path: "/repo".into(),
                    git_sections: vec![GitSection::BranchLog(range("main", "dev"))],
                    ..Options::new()
                },
            ),
            (
                &["--git-log-branch", "main", "dev", "--", "/repo"],
                Options {
                    path: "/repo".into(),
                    git_sections: vec![GitSection::BranchLog(range("main", "dev"))],
                    ..Options::new()
                },
            ),
            (
                &[
                    ".",
                    "--git-diff-branch",
                    "main",
                    "dev",
                    "--git-log-branch",
                    "main",
                    "dev",
                    "-c",
                ],
                Options {
                    clipboard: true,
                    git_sections: vec![
                        GitSection::BranchDiff(range("main", "dev")),
                        GitSection::BranchLog(range("main", "dev")),
                    ],
                    ..Options::new()
                },
            ),
        ];
        for (argv, expected) in cases {
            assert_eq!(&parse_ok(argv), expected, "{argv:?}");
        }
    }

    #[test]
    fn parse_git_sections_matrix() {
        let cases: Vec<(&[&str], Vec<GitSection>)> = vec![
            (&["--staged"], vec![GitSection::Staged]),
            (&["--diff"], vec![GitSection::Staged]),
            (&["--staged", "--staged"], vec![GitSection::Staged]),
            (&["--staged", "--diff"], vec![GitSection::Staged]),
            (&["--diff", "--staged", "--diff"], vec![GitSection::Staged]),
            (&["--unstaged", "--unstaged"], vec![GitSection::Unstaged]),
            (
                &["--unstaged", "--staged", "--unstaged", "--diff"],
                vec![GitSection::Unstaged, GitSection::Staged],
            ),
            (
                &["--git-diff-branch", "main..dev"],
                vec![GitSection::BranchDiff(range("main", "dev"))],
            ),
            (
                &["--git-diff-branch=main..dev"],
                vec![GitSection::BranchDiff(range("main", "dev"))],
            ),
            (
                &["--git-diff-branch", "main", "dev"],
                vec![GitSection::BranchDiff(range("main", "dev"))],
            ),
            (
                &["--git-log-branch", "main..dev"],
                vec![GitSection::BranchLog(range("main", "dev"))],
            ),
            (
                &["--git-log-branch=main..dev"],
                vec![GitSection::BranchLog(range("main", "dev"))],
            ),
            (
                &["--git-log-branch", "main", "dev"],
                vec![GitSection::BranchLog(range("main", "dev"))],
            ),
            (
                &[
                    "--staged",
                    "--git-log-branch=main..dev",
                    "--git-diff-branch=main..dev",
                ],
                vec![
                    GitSection::Staged,
                    GitSection::BranchLog(range("main", "dev")),
                    GitSection::BranchDiff(range("main", "dev")),
                ],
            ),
        ];
        for (argv, expected) in cases {
            let opts = parse_ok(argv);
            assert_eq!(opts.git_sections, expected, "{argv:?}");
            assert_eq!(opts.path, ".", "{argv:?}");
        }
    }

    #[test]
    fn parse_enum_values_matrix() {
        let formats = [
            ("md", Format::Md),
            ("xml", Format::Xml),
            ("json", Format::Json),
        ];
        for (name, expected) in formats {
            assert_eq!(parse_ok(&["--format", name]).format, expected, "{name}");
            let equals = format!("--format={name}");
            assert_eq!(parse_ok(&[&equals]).format, expected, "{name}");
        }

        let shells = [
            ("bash", Shell::Bash),
            ("zsh", Shell::Zsh),
            ("fish", Shell::Fish),
        ];
        for (name, expected) in shells {
            assert_eq!(
                parse_ok(&["--completions", name]).completions,
                Some(expected),
                "{name}"
            );
            let equals = format!("--completions={name}");
            assert_eq!(parse_ok(&[&equals]).completions, Some(expected), "{name}");
        }
    }

    #[test]
    fn parse_errors_matrix() {
        let missing: &[(&[&str], &str)] = &[
            (&["-i"], "-i"),
            (&["--instructions"], "--instructions"),
            (&["--completions"], "--completions"),
            (&["--format"], "--format"),
            (&["--git-diff-branch"], "--git-diff-branch"),
            (
                &["--git-diff-branch", "main"],
                "--git-diff-branch <from> <to>",
            ),
            (&["--git-log-branch"], "--git-log-branch"),
            (
                &["--git-log-branch", "main"],
                "--git-log-branch <from> <to>",
            ),
        ];
        for (argv, option) in missing {
            assert_eq!(
                parse_err(argv),
                ParseError::MissingArgument((*option).to_string()),
                "{argv:?}"
            );
        }

        let invalid: &[(&[&str], &str)] = &[
            (&["--bogus"], "unknown option '--bogus'"),
            (&["a", "b"], "unexpected argument 'b'"),
            (&["--", "a", "b"], "unexpected argument 'b'"),
            (&["-i="], "empty pattern"),
            (&["-O="], "empty value for '-O'"),
            (&["-i", ""], "empty pattern"),
            (&["--exclude= , "], "empty pattern"),
            (&["--output-file="], "empty value for '--output-file'"),
            (&["--output-file", ""], "empty value for '--output-file'"),
            (&["-O", ""], "empty value for '-O'"),
            (&["-i", "-e", "*.tmp"], "--include=-e"),
            (&["-O", "-x"], "--output-file=-x"),
            (&["--instructions", "--hidden"], "--instructions=--hidden"),
            (&["--instructions="], "empty value for '--instructions'"),
            (
                &["--completions", "powershell"],
                "unsupported shell 'powershell'",
            ),
            (&["--completions", "--dry-run"], "--completions=--dry-run"),
            (&["--format", "yaml"], "unsupported format 'yaml'"),
            (&["--format", "--hidden"], "--format=--hidden"),
            (&["--format="], "unsupported format ''"),
            (
                &["--only-changed"],
                "--only-changed requires --staged, --unstaged or --git-diff-branch",
            ),
            (
                &["--only-changed", "--git-log-branch=main..dev"],
                "--only-changed requires",
            ),
            (&["--only-changed", "--hidden"], "--only-changed requires"),
        ];
        for (argv, expected) in invalid {
            match parse_err(argv) {
                ParseError::InvalidArguments(msg) => {
                    assert!(msg.contains(expected), "{argv:?}: {msg}");
                }
                other => panic!("unexpected error for {argv:?}: {other:?}"),
            }
        }

        let bad_ranges = [
            ("main...dev", "three-dot range"),
            ("main..", "invalid revision ''"),
            ("..dev", "invalid revision ''"),
            ("-main..dev", "invalid revision '-main'"),
            ("main..-dev", "invalid revision '-dev'"),
            ("a..b..c", "invalid revision 'b..c'"),
            ("main..dev extra", "invalid revision 'dev extra'"),
        ];
        for option in ["--git-diff-branch", "--git-log-branch"] {
            for (value, expected) in bad_ranges {
                let arg = format!("{option}={value}");
                match parse_err(&[&arg]) {
                    ParseError::InvalidArguments(msg) => {
                        assert!(msg.contains(expected), "{option}={value}: {msg}");
                    }
                    other => panic!("unexpected error for {option}={value}: {other:?}"),
                }
            }
        }

        let bad_revisions: &[(&[&str], &str)] = &[
            (
                &["--git-diff-branch", "-x"],
                "invalid revision '-x' for '--git-diff-branch'",
            ),
            (
                &["--git-diff-branch", "-x..dev"],
                "invalid revision '-x' for '--git-diff-branch'",
            ),
            (
                &["--git-diff-branch", "main", "--hidden"],
                "invalid revision '--hidden' for '--git-diff-branch'",
            ),
            (
                &["--git-log-branch", "-x"],
                "invalid revision '-x' for '--git-log-branch'",
            ),
            (
                &["--git-log-branch", "-x..dev"],
                "invalid revision '-x' for '--git-log-branch'",
            ),
            (
                &["--git-log-branch", "main", "--hidden"],
                "invalid revision '--hidden' for '--git-log-branch'",
            ),
        ];
        for (argv, expected) in bad_revisions {
            assert_eq!(
                parse_err(argv),
                ParseError::InvalidArguments((*expected).to_string()),
                "{argv:?}"
            );
        }

        for option in ["--git-diff-branch", "--git-log-branch"] {
            let argv = [option, "main", "dev", "src"];
            match parse_err(&argv) {
                ParseError::InvalidArguments(msg) => {
                    assert!(msg.contains("unexpected argument 'src'"), "{msg}");
                }
                other => panic!("unexpected error for {argv:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn parse_help_and_version_precedence() {
        for flag in ["-h", "--help", "-V", "--version"] {
            let expects_help = matches!(flag, "-h" | "--help");
            let expects_version = matches!(flag, "-V" | "--version");
            let argvs: Vec<Vec<&str>> = vec![
                vec![flag],
                vec!["--git-diff-branch", flag],
                vec!["--git-diff-branch", "main", flag],
                vec!["--git-log-branch", flag],
                vec!["--git-log-branch", "main", flag],
                vec!["--only-changed", flag],
            ];
            for argv in argvs {
                let opts = parse_ok(&argv);
                assert!(opts.git_sections.is_empty(), "{argv:?}");
                assert_eq!(opts.path, ".", "{argv:?}");
                assert_eq!(opts.help, expects_help, "{argv:?}");
                assert_eq!(opts.version, expects_version, "{argv:?}");
            }
        }
    }

    #[test]
    fn parse_only_changed_matrix() {
        let cases: &[&[&str]] = &[
            &["--only-changed", "--staged"],
            &["--only-changed", "--diff"],
            &["--only-changed", "--unstaged"],
            &["--only-changed", "--git-diff-branch=main..dev"],
            &["--only-changed", "--staged", "--git-log-branch=main..dev"],
        ];
        for argv in cases {
            assert!(parse_ok(argv).only_changed, "{argv:?}");
        }
        assert!(!parse_ok(&[]).only_changed);
    }

    #[test]
    fn parse_no_files_matrix() {
        let valid: &[&[&str]] = &[
            &["--no-files", "--staged"],
            &["--no-files", "--unstaged"],
            &["--no-files", "--git-diff-branch=main..dev"],
            &["--no-files", "--git-log-branch=main..dev"],
            &["--no-files", "--staged", "--unstaged"],
            &["--no-files", "--instructions", "rules.txt"],
        ];
        for argv in valid {
            assert!(parse_ok(argv).no_files, "{argv:?}");
        }
        assert!(!parse_ok(&[]).no_files);

        let invalid: &[(&[&str], &str)] = &[
            (&["--no-files"], "--no-files requires"),
            (
                &["--no-files", "--only-changed", "--staged"],
                "cannot be combined",
            ),
        ];
        for (argv, expected) in invalid {
            match parse_err(argv) {
                ParseError::InvalidArguments(msg) => {
                    assert!(msg.contains(expected), "{argv:?}: {msg}");
                }
                other => panic!("unexpected error for {argv:?}: {other:?}"),
            }
        }
    }
}
