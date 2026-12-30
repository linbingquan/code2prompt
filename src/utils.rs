//! Shared helpers: Markdown fence sizing and human-readable byte formatting.
//!
//! No business dependencies; used by [`crate::reader`], [`crate::render`],
//! [`crate::dryrun`] and `main.rs`.

/// Minimum length of a Markdown fence that safely encloses `content`.
/// A run of N backticks inside the content requires a fence of N + 1.
#[optimize(speed)]
pub fn fence_for(content: &[u8]) -> usize {
    let mut longest = 0usize;
    let mut current = 0usize;
    for &byte in content {
        if byte == b'`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    (longest + 1).max(3)
}

const UNITS: [&str; 7] = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];

pub fn human_bytes(bytes: u64) -> String {
    human_bytes_with(bytes, 1024.0, 2)
}

pub fn human_bytes_with(bytes: u64, base: f64, precision: usize) -> String {
    let mut value = bytes as f64;
    let mut idx = 0;

    while value >= base && idx < UNITS.len() - 1 {
        value /= base;
        idx += 1;
    }

    if idx == 0 {
        format!("{} B", bytes)
    } else {
        format!("{:.*} {}", precision, value, UNITS[idx])
    }
}
