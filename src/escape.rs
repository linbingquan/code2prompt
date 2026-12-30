//! Streaming XML/JSON text escaping shared by renderers and size estimates.
//!
//! Both `*_escaped_len` and `write_*_escaped` walk the same bytes with the same
//! replacement rules, so `--dry-run` estimates match the rendered output exactly
//! without reading file contents twice. Used by [`crate::reader`] for
//! walk-time lengths and [`crate::render`] for streaming; no business
//! semantics or dependencies.

use std::io::{self, Write};

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Format a numeric XML character reference `&#xNN;` into `buf` and return it.
fn xml_char_ref(cp: u32, buf: &mut [u8; 10]) -> &str {
    buf[0..3].copy_from_slice(b"&#x");
    let mut pos = 9;
    buf[pos] = b';';
    let mut n = cp;
    loop {
        pos -= 1;
        buf[pos] = HEX[(n & 0xf) as usize];
        n >>= 4;
        if n == 0 {
            break;
        }
    }
    buf.copy_within(pos..10, 3);
    let len = 10 - pos;
    std::str::from_utf8(&buf[..3 + len]).unwrap_or("&#x0;")
}

/// Bytes that XML 1.0 forbids in character data or attribute values, except
/// tab/LF/CR which are passed through verbatim.
fn xml_control_ref(b: u8, buf: &mut [u8; 10]) -> Option<&str> {
    if matches!(b, b'\t' | b'\n' | b'\r') {
        return None;
    }
    if b < 0x20 || b == 0x7f {
        return Some(xml_char_ref(u32::from(b), buf));
    }
    None
}

fn xml_replacement(b: u8) -> Option<&'static str> {
    match b {
        b'&' => Some("&amp;"),
        b'<' => Some("&lt;"),
        b'>' => Some("&gt;"),
        b'"' => Some("&quot;"),
        b'\'' => Some("&apos;"),
        _ => None,
    }
}

pub fn xml_escaped_len(bytes: &[u8]) -> usize {
    let mut len = 0;
    let mut i = 0;
    let mut buf = [0u8; 10];
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(rep) = xml_replacement(b) {
            len += rep.len();
            i += 1;
        } else if let Some(rep) = xml_control_ref(b, &mut buf) {
            len += rep.len();
            i += 1;
        } else if b == 0xc2
            && bytes
                .get(i + 1)
                .is_some_and(|next| (0x80..=0x9f).contains(next))
        {
            // U+0080..U+009F are also disallowed by XML 1.0.
            len += xml_char_ref(u32::from(bytes[i + 1]), &mut buf).len();
            i += 2;
        } else {
            len += 1;
            i += 1;
        }
    }
    len
}

pub fn write_xml_escaped(w: &mut (impl Write + ?Sized), bytes: &[u8]) -> io::Result<()> {
    let mut start = 0;
    let mut i = 0;
    let mut buf = [0u8; 10];
    while i < bytes.len() {
        let b = bytes[i];
        let replacement: Option<&str> = if let Some(rep) = xml_replacement(b) {
            Some(rep)
        } else if let Some(rep) = xml_control_ref(b, &mut buf) {
            Some(rep)
        } else if b == 0xc2
            && bytes
                .get(i + 1)
                .is_some_and(|next| (0x80..=0x9f).contains(next))
        {
            Some(xml_char_ref(u32::from(bytes[i + 1]), &mut buf))
        } else {
            None
        };
        if let Some(rep) = replacement {
            w.write_all(&bytes[start..i])?;
            w.write_all(rep.as_bytes())?;
            i += if rep.starts_with("&#x") && b == 0xc2 {
                2
            } else {
                1
            };
            start = i;
        } else {
            i += 1;
        }
    }
    w.write_all(&bytes[start..])
}

fn json_replacement(b: u8, buf: &mut [u8; 6]) -> Option<&str> {
    match b {
        b'"' => Some("\\\""),
        b'\\' => Some("\\\\"),
        b'\n' => Some("\\n"),
        b'\r' => Some("\\r"),
        b'\t' => Some("\\t"),
        0x08 => Some("\\b"),
        0x0c => Some("\\f"),
        0x00..=0x1f => {
            buf[0..2].copy_from_slice(b"\\u");
            buf[2] = b'0';
            buf[3] = b'0';
            buf[4] = HEX[(b >> 4) as usize];
            buf[5] = HEX[(b & 0xf) as usize];
            Some(std::str::from_utf8(buf).unwrap_or("\\u0000"))
        }
        _ => None,
    }
}

pub fn json_escaped_len(bytes: &[u8]) -> usize {
    let mut len = 0;
    let mut buf = [0u8; 6];
    for &b in bytes {
        len += json_replacement(b, &mut buf).map_or(1, str::len);
    }
    len
}

pub fn write_json_escaped(w: &mut (impl Write + ?Sized), bytes: &[u8]) -> io::Result<()> {
    let mut start = 0;
    let mut buf = [0u8; 6];
    for (i, &b) in bytes.iter().enumerate() {
        if let Some(rep) = json_replacement(b, &mut buf) {
            w.write_all(&bytes[start..i])?;
            w.write_all(rep.as_bytes())?;
            start = i + 1;
        }
    }
    w.write_all(&bytes[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escaping_matches_length_and_is_well_formed() {
        let cases: &[&[u8]] = &[
            b"plain text\n",
            b"<tag attr=\"a\" & 'b'>",
            b"a\x01\x1f\x7fb",
            "U+0085: \u{0085} and café".as_bytes(),
        ];
        for input in cases {
            let mut out = Vec::new();
            write_xml_escaped(&mut out, input).unwrap();
            assert_eq!(out.len(), xml_escaped_len(input), "{input:?}");
            assert!(!out.contains(&0x85), "{input:?}");
        }
        let mut out = Vec::new();
        write_xml_escaped(&mut out, b"<a & \"b\">").unwrap();
        assert_eq!(out, b"&lt;a &amp; &quot;b&quot;&gt;");
    }

    #[test]
    fn json_escaping_matches_length_and_control_escapes() {
        let cases: &[&[u8]] = &[
            b"plain text\n",
            b"quote \" backslash \\ tab \t",
            b"\x00\x01\x08\x0c\x1f",
            "café 中文".as_bytes(),
        ];
        for input in cases {
            let mut out = Vec::new();
            write_json_escaped(&mut out, input).unwrap();
            assert_eq!(out.len(), json_escaped_len(input), "{input:?}");
            assert!(!out.iter().any(|b| *b < 0x20), "{input:?}");
        }
        let mut out = Vec::new();
        write_json_escaped(&mut out, b"a\"\n\x01").unwrap();
        assert_eq!(out, b"a\\\"\\n\\u0001");
    }
}
