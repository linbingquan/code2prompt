//! `code2prompt` binary: command-line entry point and orchestration.
//!
//! The crate is a single binary with zero external dependencies. Modules form
//! a directed acyclic dependency graph:
//!
//! ```text
//! main.rs
//! -> cli.rs          option table, usage text and pattern collection
//! -> braces.rs       brace-aware comma splitting and {a,b} expansion
//! -> glob.rs         pure glob engine (Pattern, bit-parallel NFA, classes)
//! -> escape.rs       XML/JSON streaming escaping and escaped-length counting
//! -> skip.rs         SkipReason / IgnoreMatch shared by filtering layers
//! -> filter.rs       -i / -e / --hidden / build-dir / lock-minified policy
//! -> ignore.rs       git check-ignore-aligned .gitignore engine + DirGuard
//! -> walker.rs       traversal orchestration
//! -> reader.rs       size limit, binary detection, language hint -> FileEntry
//! -> binary.rs       binary sniffing and shebang map
//! -> render.rs       md/xml/json rendering, dry-run estimates, header signatures
//! -> output_guard.rs -O overwrite guard and --instructions self-exclusion
//! -> dryrun.rs       --dry-run scan report
//! -> gitdiff.rs      staged/unstaged/branch diffs and --name-only lists
//! -> gitlog.rs       branch commit log
//! -> completions.rs  bash/zsh/fish completion scripts
//! -> clipboard.rs    clipboard integration
//! -> utils.rs        fence sizing and human byte formatting
//! ```
//!
//! Unit tests live beside each module (`#[cfg(test)]`); end-to-end CLI behavior
//! is covered by `tests/cli.rs`, `tests/format.rs`, `tests/home_masking.rs`,
//! `tests/regressions.rs` and `tests/scan_report.rs`. `tests/gitignore_parity.rs`
//! compares the engine against `git check-ignore -v --no-index` on a corpus
//! generated into a temporary directory at test time (see the `CORPUS` table in
//! `tests/gitignore_parity.rs`) and enforces the `docs/gitignore.md`
//! known-deviations table; `tests/known_limitations.rs` locks unsupported
//! syntax. Both skip automatically when `git` is not installed.

mod binary;
mod braces;
mod cli;
mod clipboard;
mod completions;
mod dryrun;
mod escape;
mod filter;
mod gitdiff;
mod gitlog;
mod glob;
mod ignore;
mod output_guard;
mod reader;
mod render;
mod skip;
mod utils;
mod walker;

use std::collections::BTreeSet;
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

fn is_broken_pipe(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::BrokenPipe
}

fn stdout_result<T>(result: io::Result<T>, what: &str) -> Result<Option<T>, u8> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(err) if is_broken_pipe(&err) => Ok(None),
        Err(err) => {
            eprintln!("error: cannot write {what}: {err}");
            Err(1)
        }
    }
}

fn report_git_error(err: &gitdiff::GitDiffError, path: &str, section: Option<&cli::GitSection>) {
    use gitdiff::GitDiffError;
    match err {
        GitDiffError::GitNotAvailable => eprintln!("error: git not found in PATH"),
        GitDiffError::NotAGitRepository => {
            eprintln!("error: '{path}' is not inside a git repository");
        }
        GitDiffError::GitCommandFailed(msg) => match section {
            Some(cli::GitSection::Staged) => eprintln!("error: git diff --staged failed: {msg}"),
            Some(cli::GitSection::Unstaged) => eprintln!("error: git diff failed: {msg}"),
            Some(cli::GitSection::BranchDiff(spec)) => {
                eprintln!("error: git diff {} failed: {msg}", spec.spec());
            }
            Some(cli::GitSection::BranchLog(spec)) => {
                eprintln!("error: git log {} failed: {msg}", spec.spec());
            }
            None => unreachable!("invariant broken"),
        },
        GitDiffError::Io(err) => match section {
            Some(cli::GitSection::Staged) => eprintln!("error: cannot get staged diff: {err}"),
            Some(cli::GitSection::Unstaged) => eprintln!("error: cannot get unstaged diff: {err}"),
            Some(cli::GitSection::BranchDiff(_)) => {
                eprintln!("error: cannot get branch diff: {err}");
            }
            Some(cli::GitSection::BranchLog(_)) => {
                eprintln!("error: cannot get branch log: {err}");
            }
            None => eprintln!("error: cannot run git: {err}"),
        },
    }
}

fn active_diff(section: &cli::GitSection, path: &str) -> Result<render::ActiveDiff, u8> {
    let result = match section {
        cli::GitSection::Staged => gitdiff::staged_diff(path),
        cli::GitSection::Unstaged => gitdiff::unstaged_diff(path),
        cli::GitSection::BranchDiff(spec) => gitdiff::branch_diff(path, spec),
        cli::GitSection::BranchLog(spec) => gitlog::branch_log(path, spec),
    };
    let content = match result {
        Ok(content) => content,
        Err(err) => {
            report_git_error(&err, path, Some(section));
            return Err(1);
        }
    };
    let (heading, dry_run_label, language) = match section {
        cli::GitSection::Staged => ("Git Staged:".to_string(), "Staged diff".to_string(), "diff"),
        cli::GitSection::Unstaged => (
            "Git Unstaged:".to_string(),
            "Unstaged diff".to_string(),
            "diff",
        ),
        cli::GitSection::BranchDiff(spec) => {
            let spec = spec.spec();
            (
                format!("Git Diff between Branches ({spec}):"),
                format!("Branch diff ({spec})"),
                "diff",
            )
        }
        cli::GitSection::BranchLog(spec) => {
            let spec = spec.spec();
            (
                format!("Git Log between Branches ({spec}):"),
                format!("Branch log ({spec})"),
                "text",
            )
        }
    };
    Ok(render::ActiveDiff {
        content,
        heading,
        dry_run_label,
        language,
    })
}

fn run() -> Result<(), u8> {
    // args_os avoids a panic on non-UTF-8 argv; such arguments are used lossily.
    let argv: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let opts = match cli::parse(&argv) {
        Ok(opts) => opts,
        Err(err) => {
            print_cli_error(&err);
            return Err(2);
        }
    };

    if opts.help {
        let _ = stdout_result(cli::print_usage(&mut io::stdout().lock()), "usage")?;
        return Ok(());
    }
    if opts.version {
        let _ = stdout_result(
            writeln!(io::stdout().lock(), "code2prompt {}", cli::VERSION),
            "version",
        )?;
        return Ok(());
    }
    if let Some(shell) = opts.completions {
        let _ = stdout_result(
            io::stdout()
                .lock()
                .write_all(completions::script(shell).as_bytes()),
            "completions script",
        )?;
        return Ok(());
    }

    let instructions = match opts.instructions_file.as_deref() {
        Some(path) => match std::fs::read_to_string(path) {
            Ok(content) => Some(content),
            Err(err) => {
                eprintln!("error: cannot read instructions file '{path}': {err}");
                return Err(1);
            }
        },
        None => None,
    };

    if !opts.git_sections.is_empty()
        && let Err(err) = gitdiff::check_git_repo(&opts.path)
    {
        report_git_error(&err, &opts.path, None);
        return Err(1);
    }
    let changed_files = if opts.only_changed {
        let mut paths = BTreeSet::new();
        for section in &opts.git_sections {
            match gitdiff::changed_files(&opts.path, section) {
                Ok(files) => paths.extend(files),
                Err(err) => {
                    report_git_error(&err, &opts.path, Some(section));
                    return Err(1);
                }
            }
        }
        if paths.is_empty() {
            eprintln!(
                "error: --only-changed requires at least one changed file in the selected git diff(s)"
            );
            return Err(1);
        }
        Some(paths)
    } else {
        None
    };

    let includes = glob::parse_all(&opts.includes);
    let excludes = glob::parse_all(&opts.excludes);
    let mut skips: Vec<(String, bool, skip::SkipReason)> = Vec::new();
    let mut record_skip = |rel: &str, is_dir: bool, reason: skip::SkipReason| {
        skips.push((rel.to_string(), is_dir, reason));
    };
    let files = if opts.no_files {
        walker::ensure_directory(&opts.path).map_err(|err| {
            eprintln!("error: cannot analyze '{}': {err}", opts.path);
            1u8
        })?;
        Vec::new()
    } else {
        let mut warn = io::stderr().lock();
        walker::collect(
            &opts.path,
            walker::Options {
                includes: &includes,
                excludes: &excludes,
                respect_gitignore: !opts.no_ignore,
                hidden: opts.hidden,
                estimate_lengths: opts.dry_run,
                changed_files: changed_files.as_ref(),
                on_skip: opts
                    .dry_run
                    .then_some(&mut record_skip as &mut dyn FnMut(&str, bool, skip::SkipReason)),
            },
            &mut warn,
        )
        .map_err(|err| {
            eprintln!("error: cannot analyze '{}': {err}", opts.path);
            1u8
        })?
    };
    let files = if opts.no_files {
        // Nothing was scanned, so there is no source file to exclude or warn
        // about; the guards would only emit misleading "excluding" messages.
        files
    } else {
        let files = match opts.output_file.as_deref() {
            Some(out) => output_guard::guard_output_file(
                out,
                &opts.path,
                opts.format,
                instructions.as_deref(),
                files,
            )?,
            None => files,
        };
        match opts.instructions_file.as_deref() {
            Some(path) => output_guard::exclude_instructions_file(path, &opts.path, files),
            None => files,
        }
    };

    let mut diffs = Vec::new();
    for section in &opts.git_sections {
        diffs.push(active_diff(section, &opts.path)?);
    }
    let sections: Vec<render::DiffSection<'_>> =
        diffs.iter().map(render::ActiveDiff::section).collect();

    let has_content = !files.is_empty()
        || instructions
            .as_ref()
            .is_some_and(|content| !content.is_empty())
        || sections.iter().any(|section| section.has_content());
    if !has_content && !opts.dry_run {
        eprintln!(
            "warning: prompt contains no source files, git sections, or instructions; run with --dry-run to inspect what was selected"
        );
    }

    let root = Path::new(&opts.path);
    let render_opts = render::RenderOptions {
        root_path: &opts.path,
        absolute_paths: opts.absolute_paths,
        instructions: instructions.as_deref(),
        format: opts.format,
        no_files: opts.no_files,
    };
    let render = |w: &mut dyn Write| -> io::Result<()> {
        let mut warn = io::stderr().lock();
        render::render_stream(root, render_opts, &files, &sections, w, &mut warn)
    };
    if opts.dry_run {
        let bytes = render::estimate_bytes(render_opts, &files, &sections);
        dryrun::print_dry_run(&files, &skips, &diffs, instructions.as_deref(), bytes);
        estimated(bytes);
        return Ok(());
    }

    if let Some(path) = opts.output_file.as_deref() {
        let file = File::create(path).map_err(|err| {
            eprintln!("error: cannot write '{path}': {err}");
            1u8
        })?;
        let written = match stdout_result(write_prompt(file, &render), "prompt")? {
            Some(bytes) => bytes,
            None => return Ok(()),
        };
        if opts.clipboard {
            // The written file is the spool: copy it to the clipboard instead
            // of rendering (and re-reading every source file) a second time.
            // finish_clipboard reports the estimate once.
            finish_clipboard(
                clipboard::copy_stream(|w| {
                    let mut source = File::open(path).map_err(|err| {
                        io::Error::new(
                            err.kind(),
                            format!("cannot read output file '{path}': {err}"),
                        )
                    })?;
                    io::copy(&mut source, w)?;
                    Ok(())
                }),
                Some(path),
            )?;
        } else {
            estimated(written);
        }
        return Ok(());
    }

    if opts.clipboard {
        finish_clipboard(clipboard::copy_stream(render), None)?;
        return Ok(());
    }

    if let Some(bytes) = stdout_result(write_prompt(io::stdout().lock(), &render), "prompt")? {
        estimated(bytes);
    }
    Ok(())
}

fn estimated(bytes: usize) {
    eprintln!("Estimated tokens: ~{}", bytes.div_ceil(4));
}

/// When `-O` has already written the prompt to `written_file`, a clipboard
/// failure is reported as a warning and does not turn a successful file write
/// into a failed command.
fn finish_clipboard(
    result: Result<usize, clipboard::ClipboardError>,
    written_file: Option<&str>,
) -> Result<(), u8> {
    match result {
        Ok(bytes) => {
            estimated(bytes);
            eprintln!(
                "Copied prompt to clipboard ({})",
                utils::human_bytes(u64::try_from(bytes).unwrap_or(u64::MAX))
            );
            Ok(())
        }
        Err(err) => {
            match err {
                clipboard::ClipboardError::NoTool { bytes, tried } => {
                    if bytes > 0 {
                        estimated(bytes);
                    }
                    if tried.is_empty() {
                        eprintln!(
                            "error: no clipboard tool available for this session (is WAYLAND_DISPLAY or DISPLAY set?)"
                        );
                    } else {
                        eprintln!(
                            "error: no working clipboard tool found (tried: {})",
                            tried.join(", ")
                        );
                    }
                }
                clipboard::ClipboardError::Io(err) => {
                    eprintln!("error: cannot copy prompt to clipboard: {err}");
                }
            }
            if let Some(path) = written_file {
                eprintln!("warning: prompt was written to '{path}' (clipboard copy failed)");
                Ok(())
            } else {
                Err(1)
            }
        }
    }
}

fn write_prompt<W: Write>(
    sink: W,
    render: &dyn Fn(&mut dyn Write) -> io::Result<()>,
) -> io::Result<usize> {
    let mut writer = BufWriter::with_capacity(64 * 1024, sink);
    let mut counter = render::CountingWriter::new(&mut writer);
    render(&mut counter)?;
    counter.flush()?;
    Ok(counter.bytes)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code),
    }
}
