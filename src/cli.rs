use std::io::{self, Write};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Default)]
pub struct Options {
    pub path: String,
    pub includes: Vec<String>,
    pub excludes: Vec<String>,
    pub output_file: Option<String>,
    pub clipboard: bool,
    pub staged: bool,
    pub hidden: bool,
    pub absolute_paths: bool,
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
  PATH                     Directory to analyze (default: .)

Options:
  -i, --include PATTERN    Include files matching glob (repeatable or comma-separated)
  -e, --exclude PATTERN    Exclude files matching glob (repeatable or comma-separated)
  -O, --output-file FILE   Write prompt to FILE instead of stdout
  -c, --clipboard          Copy prompt to system clipboard
      --staged             Include staged git diff (alias: --diff)
      --hidden             Accepted for compatibility; hidden files are included via -i
      --absolute-paths     Use absolute paths in file headers (home shown as ~)
  -h, --help               Show this help
  -V, --version            Show version

Patterns without '/' match file names at any depth; exclude wins over include.
An explicit -i overrides hidden-file and build-dir skips (except .git/).
Files ignored by .gitignore and binary files are skipped.
"#,
    )
}

fn add_patterns(list: &mut Vec<String>, value: &str) {
    for raw in value.split(',') {
        let pattern = raw.trim_matches([' ', '\t']);
        if !pattern.is_empty() {
            list.push(pattern.to_string());
        }
    }
}

pub fn parse(argv: &[String]) -> Result<Options, ParseError> {
    let mut opts = Options::new();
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
        } else if matches!(arg, "-h" | "--help") {
            opts.help = true;
        } else if matches!(arg, "-V" | "--version") {
            opts.version = true;
        } else if matches!(arg, "-c" | "--clipboard") {
            opts.clipboard = true;
        } else if matches!(arg, "--staged" | "--diff") {
            opts.staged = true;
        } else if arg == "--hidden" {
            opts.hidden = true;
        } else if arg == "--absolute-paths" {
            opts.absolute_paths = true;
        } else if matches!(arg, "-i" | "--include") {
            let value = next_arg(argv, i, arg)?;
            add_patterns(&mut opts.includes, value);
            i += 1;
        } else if matches!(arg, "-e" | "--exclude") {
            let value = next_arg(argv, i, arg)?;
            add_patterns(&mut opts.excludes, value);
            i += 1;
        } else if matches!(arg, "-O" | "--output-file") {
            let value = next_arg(argv, i, arg)?;
            opts.output_file = Some(value.to_string());
            i += 1;
        } else if arg.starts_with('-') && arg.len() > 1 {
            return Err(ParseError::InvalidArguments(format!(
                "unknown option '{arg}'"
            )));
        } else if !positional_seen {
            opts.path = arg.to_string();
            positional_seen = true;
        } else {
            return Err(ParseError::InvalidArguments(format!(
                "unexpected argument '{arg}'"
            )));
        }
        i += 1;
    }
    Ok(opts)
}

fn next_arg<'a>(argv: &'a [String], i: usize, option: &str) -> Result<&'a str, ParseError> {
    argv.get(i + 1)
        .map(String::as_str)
        .ok_or_else(|| ParseError::MissingArgument(option.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parse_clipboard_and_includes() {
        let opts = parse(&args(&["code2prompt", ".", "-c"])).unwrap();
        assert!(opts.clipboard);
        assert_eq!(opts.path, ".");

        let opts = parse(&args(&["code2prompt", "-c", "--include", "*.rs, *.toml"])).unwrap();
        assert!(opts.clipboard);
        assert_eq!(opts.includes, ["*.rs", "*.toml"]);
    }

    #[test]
    fn parse_staged_and_diff_aliases() {
        assert!(parse(&args(&["code2prompt", "--staged"])).unwrap().staged);
        assert!(parse(&args(&["code2prompt", "--diff"])).unwrap().staged);
    }

    #[test]
    fn parse_hidden_compatibility() {
        let opts = parse(&args(&[
            "code2prompt",
            ".",
            "--hidden",
            "--diff",
            "-i",
            "src/main.rs",
        ]))
        .unwrap();
        assert!(opts.hidden);
        assert!(opts.staged);
        assert_eq!(opts.includes, ["src/main.rs"]);
    }

    #[test]
    fn parse_absolute_paths_flag() {
        let opts = parse(&args(&["code2prompt", "--absolute-paths", "src"])).unwrap();
        assert!(opts.absolute_paths);
        assert_eq!(opts.path, "src");
        assert!(!parse(&args(&["code2prompt"])).unwrap().absolute_paths);
    }

    #[test]
    fn parse_errors() {
        assert_eq!(
            parse(&args(&["code2prompt", "-i"])).unwrap_err(),
            ParseError::MissingArgument("-i".to_string())
        );
        assert!(matches!(
            parse(&args(&["code2prompt", "--bogus"])).unwrap_err(),
            ParseError::InvalidArguments(_)
        ));
        assert!(matches!(
            parse(&args(&["code2prompt", "a", "b"])).unwrap_err(),
            ParseError::InvalidArguments(_)
        ));
        assert!(matches!(
            parse(&args(&["code2prompt", "--", "a", "b"])).unwrap_err(),
            ParseError::InvalidArguments(_)
        ));
    }

    #[test]
    fn parse_double_dash_path() {
        let opts = parse(&args(&["code2prompt", "--", "-weird-dir"])).unwrap();
        assert_eq!(opts.path, "-weird-dir");
    }
}
