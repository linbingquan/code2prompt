//! Binary sniffing and shebang-to-language mapping.
//!
//! Pure byte inspection with no filesystem or filtering knowledge; used by
//! [`crate::reader`] during traversal and [`crate::render`] when re-checking
//! files just before streaming.

const MAP: &[(&str, &str)] = &[
    ("bash", "bash"),
    ("sh", "bash"),
    ("zsh", "bash"),
    ("ksh", "bash"),
    ("fish", "bash"),
    ("dash", "bash"),
    ("python", "python"),
    ("python2", "python"),
    ("python3", "python"),
    ("pypy", "python"),
    ("pypy3", "python"),
    ("node", "javascript"),
    ("nodejs", "javascript"),
    ("ruby", "ruby"),
    ("perl", "perl"),
    ("php", "php"),
    ("lua", "lua"),
    ("awk", "awk"),
    ("gawk", "awk"),
    ("pwsh", "powershell"),
    ("powershell", "powershell"),
    ("deno", "typescript"),
    ("ts-node", "typescript"),
];

/// Inspect the whole `content` when deciding whether a file is binary.
/// A NUL byte anywhere in the file (including past an 8 KiB prefix) or a UTF-16
/// BOM marks the file as binary, as does a high proportion of invalid UTF-8.
#[optimize(speed)]
pub fn is_binary(content: &[u8]) -> bool {
    if content.starts_with(&[0xff, 0xfe]) || content.starts_with(&[0xfe, 0xff]) {
        return true;
    }
    if content.contains(&0) {
        return true;
    }
    match std::str::from_utf8(content) {
        Ok(_) => false,
        Err(err) => {
            // Count only the bytes that actually belong to invalid UTF-8
            // sequences; `content.len() - err.valid_up_to()` would wrongly
            // count all valid ASCII that follows the first bad byte.
            let bad = err.error_len().unwrap_or(content.len() - err.valid_up_to());
            let mut invalid = bad;
            let mut rest = &content[err.valid_up_to() + bad..];
            while let Err(err) = std::str::from_utf8(rest) {
                let bad = err.error_len().unwrap_or(rest.len() - err.valid_up_to());
                invalid += bad;
                rest = &rest[err.valid_up_to() + bad..];
            }
            invalid * 20 > content.len()
        }
    }
}

pub fn shebang_language(content: &[u8]) -> std::borrow::Cow<'_, str> {
    // Split on the first line before bounding the scan: a multi-byte UTF-8
    // character straddling byte 512 after a short shebang must not discard it.
    let line_bytes = content.split(|&b| b == b'\n').next().unwrap_or(&[]);
    let prefix = &line_bytes[..line_bytes.len().min(512)];
    let text = match std::str::from_utf8(prefix) {
        Ok(text) => text,
        Err(err) => std::str::from_utf8(&prefix[..err.valid_up_to()]).unwrap_or(""),
    };
    let Some(rest) = text.trim_start().strip_prefix("#!") else {
        return std::borrow::Cow::Borrowed("");
    };
    let mut tokens = rest.split([' ', '\t']).filter(|tok| !tok.is_empty());
    let Some(first) = tokens.next() else {
        return std::borrow::Cow::Borrowed("");
    };
    let mut name = first.rsplit('/').next().unwrap_or(first);
    if name == "env" {
        match tokens.find(|tok| !tok.starts_with('-')) {
            Some(tok) => name = tok.rsplit('/').next().unwrap_or(tok),
            None => return std::borrow::Cow::Borrowed(""),
        }
    }
    match MAP.iter().find(|(from, _)| *from == name) {
        Some((_, to)) => std::borrow::Cow::Borrowed(to),
        None => std::borrow::Cow::Borrowed(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shebang_detection() {
        assert_eq!(shebang_language(b"#!/usr/bin/env bash\necho hi\n"), "bash");
        assert_eq!(shebang_language(b"#!/bin/sh\n"), "bash");
        assert_eq!(shebang_language(b"#!/usr/bin/env -S bash -x\n"), "bash");
        assert_eq!(shebang_language(b"#!/usr/bin/env python3\n"), "python");
        assert_eq!(shebang_language(b"#!/usr/bin/python\n"), "python");
        assert_eq!(shebang_language(b"#!/usr/bin/node\n"), "javascript");
        assert_eq!(shebang_language(b"#!/usr/bin/env ts-node\n"), "typescript");
        assert_eq!(shebang_language(b"#!/usr/bin/Rscript\n"), "Rscript");
        assert_eq!(shebang_language(b"#!/usr/bin/env\n"), "");
        assert_eq!(shebang_language(b"echo hi\n"), "");
        assert_eq!(shebang_language(b""), "");

        // A multi-byte character crossing the 512-byte scan bound must not
        // hide a valid shebang on the first line.
        let mut split_utf8 = b"#!/usr/bin/env python3\n".to_vec();
        split_utf8.extend_from_slice(&b"a".repeat(510 - 22));
        split_utf8.extend_from_slice("中\nprint(1)\n".as_bytes());
        assert_eq!(shebang_language(&split_utf8), "python");
    }

    #[test]
    fn binary_detection() {
        assert!(!is_binary(b"plain text\n"));
        assert!(!is_binary("café\n".as_bytes()));
        assert!(is_binary(b"text\0more"));
        assert!(is_binary(&[0xff, 0xfe, b'h', 0x00]));
        assert!(is_binary(&[0x80; 64]));
        assert!(!is_binary("hello café\n".as_bytes()));
    }

    #[test]
    fn binary_detection_inspects_entire_file() {
        let mut nul_after_header = vec![b'a'; 8192 + 4096];
        nul_after_header[8192] = 0;
        assert!(is_binary(&nul_after_header));

        let mut invalid_utf8_after_header = vec![b'a'; 8192 + 4096];
        for byte in &mut invalid_utf8_after_header[8192..] {
            *byte = 0x80;
        }
        assert!(is_binary(&invalid_utf8_after_header));

        let mut valid_text = vec![b'a'; 8192 + 4096];
        valid_text.push(b'x');
        assert!(!is_binary(&valid_text));
    }

    #[test]
    fn single_invalid_utf8_byte_with_long_ascii_tail_is_text() {
        let mut data = b"Title: caf\xe9\n".to_vec();
        data.extend_from_slice(b"This is a normal text line.\n".repeat(2000).as_slice());
        assert!(!is_binary(&data));

        // A genuinely high proportion of invalid bytes is still binary.
        let mut noisy = vec![b'a'; 64];
        noisy[..16].fill(0x80);
        assert!(is_binary(&noisy));
    }
}
