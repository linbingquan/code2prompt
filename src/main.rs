mod binary;
mod cli;
mod clipboard;
mod gitdiff;
mod gitignore;
mod glob;
mod render;
mod walker;

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;

fn print_cli_error(err: &cli::ParseError) {
    let mut stderr = io::stderr().lock();
    match err {
        cli::ParseError::MissingArgument(option) => {
            let _ = writeln!(stderr, "error: missing argument for '{option}'");
        }
        cli::ParseError::InvalidArguments(message) => {
            let _ = writeln!(stderr, "error: {message}");
        }
    }
    let _ = cli::print_usage(&mut stderr);
}

fn run() -> Result<(), u8> {
    let argv: Vec<String> = std::env::args().collect();
    let opts = cli::parse(&argv).unwrap_or_else(|err| {
        print_cli_error(&err);
        std::process::exit(if matches!(err, cli::ParseError::MissingArgument(_)) {
            2
        } else {
            1
        });
    });

    if opts.help {
        cli::print_usage(&mut io::stdout().lock()).expect("cannot write usage");
        return Ok(());
    }
    if opts.version {
        println!("code2prompt {}", cli::VERSION);
        return Ok(());
    }

    let includes = glob::parse_all(&opts.includes);
    let excludes = glob::parse_all(&opts.excludes);
    let files = walker::collect(
        &opts.path,
        walker::Options {
            includes: &includes,
            excludes: &excludes,
            respect_gitignore: true,
        },
    )
    .unwrap_or_else(|err| {
        eprintln!("error: cannot analyze '{}': {err}", opts.path);
        std::process::exit(1);
    });

    let diff = if opts.staged {
        Some(gitdiff::staged_diff(&opts.path).unwrap_or_else(|err| {
            match err {
                gitdiff::GitDiffError::GitNotAvailable => {
                    eprintln!("error: git not found in PATH");
                }
                gitdiff::GitDiffError::NotAGitRepository => {
                    eprintln!("error: '{}' is not inside a git repository", opts.path);
                }
                gitdiff::GitDiffError::GitDiffFailed(msg) => {
                    eprintln!("error: git diff --staged failed: {msg}");
                }
                gitdiff::GitDiffError::Io(err) => {
                    eprintln!("error: cannot get staged diff: {err}");
                }
            }
            std::process::exit(1);
        }))
    } else {
        None
    };

    let root = Path::new(&opts.path);
    let render = |w: &mut dyn Write| -> io::Result<()> {
        let mut warn = io::stderr().lock();
        render::render_stream(
            root,
            &opts.path,
            &files,
            diff.as_deref(),
            w,
            &mut warn,
            opts.absolute_paths,
        )
    };
    let estimated = |bytes: usize| eprintln!("Estimated tokens: ~{}", bytes.div_ceil(4));

    if opts.clipboard {
        match clipboard::copy_stream(render) {
            Ok(bytes) => {
                estimated(bytes);
                eprintln!("Copied prompt to clipboard ({bytes} bytes)");
            }
            Err(clipboard::ClipboardError::NoTool { bytes }) => {
                estimated(bytes);
                eprintln!(
                    "error: no working clipboard tool found (tried wl-copy, xclip, xsel, pbcopy, clip)"
                );
                return Err(1);
            }
        }
        return Ok(());
    }

    if let Some(path) = opts.output_file.as_deref() {
        let file = File::create(path).unwrap_or_else(|err| {
            eprintln!("error: cannot write '{path}': {err}");
            std::process::exit(1);
        });
        write_prompt(file, &render, estimated);
    } else {
        let stdout = io::stdout();
        write_prompt(stdout.lock(), &render, estimated);
    }
    Ok(())
}

fn write_prompt<W: Write, R: Fn(&mut dyn Write) -> io::Result<()>, E: Fn(usize)>(
    sink: W,
    render: &R,
    estimated: E,
) {
    let mut writer = BufWriter::new(sink);
    let mut counter = render::CountingWriter::new(&mut writer);
    render(&mut counter).unwrap_or_else(|err| {
        eprintln!("error: cannot render prompt: {err}");
        std::process::exit(1);
    });
    counter.flush().unwrap_or_else(|err| {
        eprintln!("error: cannot write prompt: {err}");
        std::process::exit(1);
    });
    estimated(counter.bytes);
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code),
    }
}
