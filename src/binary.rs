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

#[optimize(speed)]
pub fn is_binary(content: &[u8]) -> bool {
    if content.starts_with(&[0xff, 0xfe]) || content.starts_with(&[0xfe, 0xff]) {
        return true;
    }
    let head = &content[..content.len().min(8192)];
    if head.contains(&0) {
        return true;
    }
    match std::str::from_utf8(head) {
        Ok(_) => false,
        Err(err) => {
            let invalid = head.len() - err.valid_up_to();
            invalid * 20 > head.len()
        }
    }
}

pub fn shebang_language(content: &[u8]) -> std::borrow::Cow<'_, str> {
    let Ok(text) = std::str::from_utf8(&content[..content.len().min(512)]) else {
        return std::borrow::Cow::Borrowed("");
    };
    let Some(first_line) = text.lines().next() else {
        return std::borrow::Cow::Borrowed("");
    };
    let Some(rest) = first_line.trim_start().strip_prefix("#!") else {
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
}
