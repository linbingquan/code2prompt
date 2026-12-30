//! Clipboard integration for `-c` / `--clipboard`.
//!
//! Probes platform tools, skips those whose display server is absent, and
//! streams the prompt from a single rendering pass through [`CountingWriter`].
//! Invoked only by `main.rs`; depends on [`crate::render`] for the counting
//! writer.

use std::io::{self, BufWriter, Write};
use std::process::{Command, Stdio};

use crate::render::CountingWriter;

pub enum ClipboardError {
    NoTool {
        bytes: usize,
        tried: Vec<&'static str>,
    },
    /// An IO error while rendering the prompt, reading the spool file,
    /// or streaming to the clipboard tool.
    Io(io::Error),
}

fn tools() -> &'static [&'static [&'static str]] {
    match std::env::consts::OS {
        "linux" => &[
            &["wl-copy"],
            &["xclip", "-selection", "clipboard"],
            &["xsel", "--clipboard", "--input"],
        ],
        "macos" => &[&["pbcopy"]],
        "windows" => &[&["clip"]],
        _ => &[],
    }
}

/// Skip tools whose display server is absent, so a doomed tool never causes a
/// full (potentially huge) prompt render before the next one is tried.
fn tool_available(argv: &[&str]) -> bool {
    match argv[0] {
        "wl-copy" => std::env::var_os("WAYLAND_DISPLAY").is_some(),
        "xclip" | "xsel" => std::env::var_os("DISPLAY").is_some(),
        _ => true,
    }
}

/// Explicit opt-out for headless and CI environments. Clearing `PATH` is not
/// enough on Windows, where `clip.exe` is resolved from System32 regardless of
/// `PATH`, so tests and automation need a deterministic way to disable probing.
fn disabled() -> bool {
    std::env::var_os("CODE2PROMPT_NO_CLIPBOARD").is_some()
}

pub fn copy_stream<R>(render: R) -> Result<usize, ClipboardError>
where
    R: Fn(&mut dyn Write) -> io::Result<()>,
{
    if disabled() {
        return Err(ClipboardError::NoTool {
            bytes: 0,
            tried: Vec::new(),
        });
    }
    let candidates: Vec<&'static [&'static str]> = tools()
        .iter()
        .copied()
        .filter(|argv| tool_available(argv))
        .collect();
    let tried: Vec<&'static str> = candidates.iter().map(|argv| argv[0]).collect();
    let mut last_bytes = 0;
    for argv in candidates {
        let mut child = match Command::new(argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => continue,
        };
        let Some(mut stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            continue;
        };
        let mut writer = CountingWriter::new(BufWriter::new(&mut stdin));
        let rendered = render(&mut writer);
        let flushed = writer.flush();
        last_bytes = writer.bytes;
        drop(writer);
        drop(stdin);
        match rendered {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => {
                let _ = child.kill();
                let _ = child.wait();
                continue;
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ClipboardError::Io(err));
            }
        }
        if flushed.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            continue;
        }
        if let Ok(status) = child.wait()
            && status.success()
        {
            return Ok(last_bytes);
        }
    }
    Err(ClipboardError::NoTool {
        bytes: last_bytes,
        tried,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_are_configured_for_supported_platforms() {
        assert!(matches!(
            std::env::consts::OS,
            "linux" | "macos" | "windows"
        ));
        assert!(!tools().is_empty());
    }

    #[test]
    fn non_session_tools_are_always_available() {
        assert!(tool_available(&["pbcopy"]));
        assert!(tool_available(&["clip"]));
    }
}
