//! Brace-aware comma splitting and `{a,b}` expansion for CLI glob patterns.
//!
//! Only `cli.rs` calls into this module: `.gitignore` rules deliberately do
//! not support brace expansion. Escapes (`\{`, `\}`, `\,`) and `[...]` character
//! classes are respected so a comma or brace inside them is never a delimiter.

const MAX_EXPANSIONS: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManyExpansions;

/// Split a comma-separated CLI value on unescaped commas outside brace groups
/// and character classes. For example `*.{rs,toml},*.md` yields two chunks.
pub fn split_commas(value: &str) -> Vec<&str> {
    let bytes = value.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    let mut in_class = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if bytes.get(i + 1) == Some(&b'{') => {
                // An escaped brace pair \{...\} denotes literal braces; keep
                // any commas inside it with the same pattern.
                let mut j = i + 2;
                let mut nested = 0usize;
                let mut closed = false;
                while j + 1 < bytes.len() {
                    if bytes[j] == b'\\' {
                        if bytes[j + 1] == b'{' {
                            nested += 1;
                        } else if bytes[j + 1] == b'}' {
                            if nested == 0 {
                                closed = true;
                                j += 2;
                                break;
                            }
                            nested -= 1;
                        }
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                i = if closed { j } else { i + 2 };
                continue;
            }
            b'\\' => {
                i += 2;
                continue;
            }
            b'[' if !in_class => in_class = true,
            b']' if in_class => in_class = false,
            b'{' if !in_class => depth += 1,
            b'}' if !in_class => depth = depth.saturating_sub(1),
            b',' if !in_class && depth == 0 => {
                parts.push(&value[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&value[start..]);
    parts
}

/// Expand all unescaped, comma-containing `{...}` groups (including nested
/// ones) into the cartesian product of their alternatives. `\{` and `\}` become
/// literal braces understood by [`crate::glob`] as ordinary characters.
pub fn expand(input: &str) -> Result<Vec<String>, TooManyExpansions> {
    let mut out = Vec::new();
    expand_into(input, &mut out)?;
    Ok(out)
}

fn expand_into(input: &str, out: &mut Vec<String>) -> Result<(), TooManyExpansions> {
    let bytes = input.as_bytes();
    if let Some((open, close, commas)) = first_group(bytes) {
        let prefix = &input[..open];
        let inner = &input[open + 1..close];
        let suffix = &input[close + 1..];
        let mut start = 0;
        for comma in commas.into_iter().chain(std::iter::once(inner.len())) {
            let alt = inner[start..comma].trim_matches([' ', '\t']);
            let mut combined = String::with_capacity(prefix.len() + alt.len() + suffix.len());
            combined.push_str(prefix);
            combined.push_str(alt);
            combined.push_str(suffix);
            expand_into(&combined, out)?;
            start = comma + 1;
        }
        Ok(())
    } else {
        if out.len() >= MAX_EXPANSIONS {
            return Err(TooManyExpansions);
        }
        out.push(unescape_braces(input));
        Ok(())
    }
}

/// Locate the first unescaped `{` whose matching `}` encloses at least one
/// top-level comma. Groups without a comma are left literal so that recursion
/// can still find an expandable nested group later in the string.
fn first_group(bytes: &[u8]) -> Option<(usize, usize, Vec<usize>)> {
    let mut in_class = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 2;
                continue;
            }
            b'[' if !in_class => in_class = true,
            b']' if in_class => in_class = false,
            b'{' if !in_class => {
                if let Some((close, commas)) = matching_close(bytes, i) {
                    return Some((i, close, commas));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn matching_close(bytes: &[u8], open: usize) -> Option<(usize, Vec<usize>)> {
    let mut depth = 0usize;
    let mut commas = Vec::new();
    let mut in_class = false;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 2;
                continue;
            }
            b'[' if !in_class => in_class = true,
            b']' if in_class => in_class = false,
            b'{' if !in_class => depth += 1,
            b'}' if !in_class => {
                depth -= 1;
                if depth == 0 {
                    return (!commas.is_empty()).then_some((i, commas));
                }
            }
            b',' if !in_class && depth == 1 => commas.push(i - open - 1),
            _ => {}
        }
        i += 1;
    }
    None
}

fn unescape_braces(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && matches!(chars.peek(), Some('{' | '}')) {
            out.push(chars.next().unwrap());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_commas_is_brace_and_class_aware() {
        assert_eq!(split_commas("*.rs,*.toml"), ["*.rs", "*.toml"]);
        assert_eq!(split_commas("*.{rs,toml},*.md"), ["*.{rs,toml}", "*.md"]);
        assert_eq!(
            split_commas("src/{a,b/{c,d}}.rs,docs/**"),
            ["src/{a,b/{c,d}}.rs", "docs/**"]
        );
        assert_eq!(split_commas(r"a\,b,c"), [r"a\,b", "c"]);
        assert_eq!(split_commas(r"\{a,b\},*.rs"), [r"\{a,b\}", "*.rs"]);
        assert_eq!(split_commas("[{a,b}].txt,*.rs"), ["[{a,b}].txt", "*.rs"]);
    }

    #[test]
    fn expand_simple_and_nested_groups() {
        assert_eq!(expand("*.{rs,toml}").unwrap(), ["*.rs", "*.toml"]);
        assert_eq!(
            expand("src/{a,b}/main.rs").unwrap(),
            ["src/a/main.rs", "src/b/main.rs"]
        );
        assert_eq!(
            expand("src/{a,b/{c,d}}.rs").unwrap(),
            ["src/a.rs", "src/b/c.rs", "src/b/d.rs"]
        );
        assert_eq!(expand("{a,b}{1,2}").unwrap(), ["a1", "a2", "b1", "b2"]);
    }

    #[test]
    fn expand_preserves_escapes_and_unmatched_braces() {
        assert_eq!(expand(r"\{a,b\}").unwrap(), ["{a,b}"]);
        assert_eq!(expand(r"\{a,b\},*.rs").unwrap(), ["{a,b},*.rs"]);
        assert_eq!(expand(r"\{a,b\}\,*.rs").unwrap(), [r"{a,b}\,*.rs"]);
        assert_eq!(expand("a{b,c").unwrap(), ["a{b,c"]);
        assert_eq!(expand("a}b{c,d}").unwrap(), ["a}bc", "a}bd"]);
        assert_eq!(expand("*.{rs,}").unwrap(), ["*.rs", "*."]);
        assert_eq!(expand("[{a,b}].txt").unwrap(), ["[{a,b}].txt"]);
    }

    #[test]
    fn expand_rejects_pathological_blowup() {
        let input = format!("{}{}", "{a,b}".repeat(20), "{c,d}".repeat(20));
        assert_eq!(expand(&input), Err(TooManyExpansions));
    }
}
