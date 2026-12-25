use std::io::{self, BufWriter, Write};
use std::process::{Command, Stdio};

use crate::render::CountingWriter;

pub enum ClipboardError {
    NoTool { bytes: usize },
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

fn spawn_failed(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidInput
    )
}

pub fn copy_stream<R>(render: R) -> Result<usize, ClipboardError>
where
    R: Fn(&mut dyn Write) -> io::Result<()>,
{
    let mut last_bytes = 0;
    for argv in tools() {
        let mut child = match Command::new(argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(err) if spawn_failed(&err) => continue,
            Err(_) => continue,
        };
        let mut stdin = child.stdin.take().expect("piped stdin");
        let mut writer = CountingWriter::new(BufWriter::new(&mut stdin));
        let rendered = render(&mut writer);
        let flushed = writer.flush();
        last_bytes = writer.bytes;
        drop(writer);
        drop(stdin);
        if rendered.is_err() || flushed.is_err() {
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
    Err(ClipboardError::NoTool { bytes: last_bytes })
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
    fn spawn_error_classification() {
        assert!(spawn_failed(&io::Error::new(
            io::ErrorKind::NotFound,
            "missing"
        )));
        assert!(!spawn_failed(&io::Error::other("broken")));
    }
}
