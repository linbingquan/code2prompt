//! Pure glob matching engine shared by CLI filters and `.gitignore` rules.
//!
//! Semantics follow gitignore's `literal_separator(true)` model:
//! - `*` and `?` never cross `/`;
//! - `**` is special only at a segment boundary (`**/`, `/**/`, or trailing `/**`);
//! - `[...]` character classes never match `/`;
//! - `\` escapes the next byte.
//!
//! Compiles a pattern into tokens and a 256-bit character-class bitmap, and
//! matches with a bit-parallel NFA (stack-allocated for short paths,
//! heap-backed for long ones). `matches_prefix` is a sound pruning probe used
//! by directory traversal. No business semantics: no filesystem, filtering or
//! configuration knowledge. Consumed by [`crate::cli`], [`crate::filter`] and
//! [`crate::ignore`].

#[derive(Clone, Copy, Debug)]
enum Token {
    Literal(u8),
    Any,
    Star,
    GlobStar,
    GlobStarSlash,
    Class(usize),
}

#[derive(Clone, Debug)]
pub struct Pattern {
    clean: String,
    basename_only: bool,
    tokens: Vec<Token>,
    classes: Vec<[u64; 4]>,
}

impl Pattern {
    pub fn parse(raw: &str) -> Self {
        // Clean once so matching, classification and pruning agree on the pattern.
        let clean = normalize_pattern(raw);
        let basename_only = !clean.is_empty() && !clean.contains('/');
        let (tokens, classes) = tokenize(&clean);
        Self {
            clean,
            basename_only,
            tokens,
            classes,
        }
    }

    pub fn clean(&self) -> &str {
        &self.clean
    }

    pub fn basename_only(&self) -> bool {
        self.basename_only
    }

    #[inline]
    pub fn matches(&self, text: &str) -> bool {
        let tokens = self.tokens.as_slice();
        let classes = self.classes.as_slice();
        // Fast paths for the overwhelmingly common pattern shapes; the
        // bit-parallel NFA below stays as the general fallback.
        if tokens.iter().all(|t| matches!(t, Token::Literal(_))) {
            return text.len() == tokens.len()
                && tokens
                    .iter()
                    .zip(text.as_bytes())
                    .all(|(t, b)| matches!(t, Token::Literal(c) if *c == *b));
        }
        if let [Token::Star] = tokens {
            return !text.contains('/');
        }
        if let [Token::Star, suffix @ ..] = tokens
            && suffix.iter().all(|t| matches!(t, Token::Literal(_)))
        {
            // `*suffix`: the star cannot cross '/', and the split point is
            // unique, so a slash-free head plus an exact tail is precise.
            let bytes = text.as_bytes();
            if bytes.len() < suffix.len() {
                return false;
            }
            let (head, tail) = bytes.split_at(bytes.len() - suffix.len());
            return !head.contains(&b'/')
                && suffix
                    .iter()
                    .zip(tail)
                    .all(|(t, b)| matches!(t, Token::Literal(c) if *c == *b));
        }
        match_tokens(tokens, classes, text)
    }

    /// True when some extension of `prefix` could match the whole pattern,
    /// i.e. a file under `prefix` (which should end with '/') can still match.
    /// Every token kind can consume some non-empty continuation, so a state
    /// surviving at the end of `prefix` always extends to a full match.
    pub fn matches_prefix(&self, prefix: &str) -> bool {
        prefix_tokens(&self.tokens, &self.classes, prefix.as_bytes())
    }
}

pub fn parse_all(raw: &[String]) -> Vec<Pattern> {
    raw.iter().map(|s| Pattern::parse(s)).collect()
}

/// Parse `[abc]`, `[!a-z]`, `[^a-z]` into a 256-bit byte acceptance set.
/// Returns `None` for an unclosed `[` so the caller treats it as a literal.
fn parse_class(bytes: &[u8]) -> Option<([u64; 4], usize)> {
    debug_assert_eq!(bytes[0], b'[');
    let mut i = 1;
    let negated = matches!(bytes.get(i), Some(b'!' | b'^'));
    if negated {
        i += 1;
    }
    let mut bits = [0u64; 4];
    let mut first = true;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b']' && !first {
            return Some((finalize_class(bits, negated), i + 1));
        }
        first = false;
        let lo = if c == b'\\' && i + 1 < bytes.len() {
            i += 1;
            bytes[i]
        } else {
            c
        };
        i += 1;
        if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] != b']' {
            i += 1;
            let mut hi = bytes[i];
            if hi == b'\\' && i + 1 < bytes.len() {
                i += 1;
                hi = bytes[i];
            }
            i += 1;
            for b in lo..=hi {
                set_class(&mut bits, b);
            }
        } else {
            set_class(&mut bits, lo);
        }
    }
    None
}

#[inline]
fn set_class(bits: &mut [u64; 4], b: u8) {
    bits[(b >> 6) as usize] |= 1u64 << (b & 63);
}

#[inline]
fn clear_class(bits: &mut [u64; 4], b: u8) {
    bits[(b >> 6) as usize] &= !(1u64 << (b & 63));
}

fn finalize_class(mut bits: [u64; 4], negated: bool) -> [u64; 4] {
    if negated {
        for word in &mut bits {
            *word = !*word;
        }
    }
    // Character classes never cross directory boundaries.
    clear_class(&mut bits, b'/');
    bits
}

fn tokenize(pattern: &str) -> (Vec<Token>, Vec<[u64; 4]>) {
    let bytes = pattern.as_bytes();
    let mut tokens = Vec::with_capacity(bytes.len());
    let mut classes = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => {
                i += 1;
                tokens.push(Token::Literal(bytes[i]));
                i += 1;
            }
            b'[' => {
                if let Some((class, next)) = parse_class(&bytes[i..]) {
                    tokens.push(Token::Class(classes.len()));
                    classes.push(class);
                    i += next;
                } else {
                    tokens.push(Token::Literal(b'['));
                    i += 1;
                }
            }
            b'*' => {
                let run_start = i;
                while i < bytes.len() && bytes[i] == b'*' {
                    i += 1;
                }
                let run_len = i - run_start;
                // gitignore only gives `**` special meaning at a segment
                // boundary: `(start|/)**(/|end)`. Anywhere else it degrades
                // to ordinary `*`, which does not cross '/'.
                let at_segment_start = run_start == 0 || bytes[run_start - 1] == b'/';
                let at_segment_end = i == bytes.len() || bytes[i] == b'/';
                if run_len >= 2 && at_segment_start && at_segment_end {
                    if i < bytes.len() && bytes[i] == b'/' {
                        tokens.push(Token::GlobStarSlash);
                        i += 1;
                    } else {
                        tokens.push(Token::GlobStar);
                    }
                } else {
                    for _ in 0..run_len {
                        tokens.push(Token::Star);
                    }
                }
            }
            b'?' => {
                tokens.push(Token::Any);
                i += 1;
            }
            b => {
                tokens.push(Token::Literal(b));
                i += 1;
            }
        }
    }
    (tokens, classes)
}

#[inline]
fn get(bits: &[u64], i: usize) -> bool {
    (bits[i >> 6] >> (i & 63)) & 1 != 0
}

#[inline]
fn set(bits: &mut [u64], i: usize) {
    bits[i >> 6] |= 1 << (i & 63);
}

#[inline]
fn step(token: Token, classes: &[[u64; 4]], bytes: &[u8], dp: &[u64], next: &mut [u64]) {
    let n = bytes.len();
    match token {
        Token::Literal(c) => {
            for (j, &b) in bytes.iter().enumerate() {
                if get(dp, j) && b == c {
                    set(next, j + 1);
                }
            }
        }
        Token::Any => {
            for (j, &b) in bytes.iter().enumerate() {
                if get(dp, j) && b != b'/' {
                    set(next, j + 1);
                }
            }
        }
        Token::Class(idx) => {
            let class = classes[idx];
            for (j, &b) in bytes.iter().enumerate() {
                if get(dp, j) && (class[(b >> 6) as usize] >> (b & 63)) & 1 != 0 {
                    set(next, j + 1);
                }
            }
        }
        Token::Star => {
            next.copy_from_slice(dp);
            for (j, &b) in bytes.iter().enumerate() {
                if get(next, j) && b != b'/' {
                    set(next, j + 1);
                }
            }
        }
        Token::GlobStar => {
            next.copy_from_slice(dp);
            for j in 0..n {
                if get(next, j) {
                    set(next, j + 1);
                }
            }
        }
        Token::GlobStarSlash => {
            // `**/` matches zero or more complete directory segments, so the
            // continuation may only start at a segment boundary: either where
            // `dp` is active at a boundary (zero segments), or right after any
            // subsequent '/' (one or more segments).
            let mut seen = false;
            for j in 0..=n {
                let boundary = get(dp, j) && (j == 0 || bytes[j - 1] == b'/');
                if seen && j > 0 && bytes[j - 1] == b'/' {
                    set(next, j);
                }
                if boundary {
                    set(next, j);
                    seen = true;
                }
            }
        }
    }
}

fn run_tokens(tokens: &[Token], classes: &[[u64; 4]], bytes: &[u8]) -> bool {
    let words = (bytes.len() >> 6) + 1;
    let mut stack = [0u64; 16];
    let mut heap;
    let (dp, next): (&mut [u64], &mut [u64]) = if words <= 8 {
        stack[..words * 2].split_at_mut(words)
    } else {
        heap = vec![0u64; words * 2];
        heap.split_at_mut(words)
    };
    set(dp, 0);
    let n = bytes.len();
    for &token in tokens {
        next.fill(0);
        step(token, classes, bytes, dp, next);
        if !next.iter().any(|&w| w != 0) {
            return false;
        }
        dp.swap_with_slice(next);
    }
    get(dp, n)
}

fn prefix_tokens(tokens: &[Token], classes: &[[u64; 4]], bytes: &[u8]) -> bool {
    if tokens.is_empty() {
        return false;
    }
    let mut stack = [0u64; 16];
    let mut heap;
    let n = bytes.len();
    let words = (n >> 6) + 1;
    let (dp, next): (&mut [u64], &mut [u64]) = if words <= 8 {
        stack[..words * 2].split_at_mut(words)
    } else {
        heap = vec![0u64; words * 2];
        heap.split_at_mut(words)
    };
    set(dp, 0);
    if n == 0 {
        return true;
    }
    for (i, &token) in tokens.iter().enumerate() {
        next.fill(0);
        step(token, classes, bytes, dp, next);
        if !next.iter().any(|&w| w != 0) {
            return false;
        }
        if i + 1 < tokens.len() && get(next, n) {
            return true;
        }
        dp.swap_with_slice(next);
    }
    // A trailing `**` consumes any extension of the prefix (including nested
    // directories), so `src/**` keeps `src/nested/` for further traversal.
    get(dp, n) && matches!(tokens.last(), Some(Token::GlobStar))
}

#[optimize(speed)]
#[inline]
fn match_tokens(tokens: &[Token], classes: &[[u64; 4]], text: &str) -> bool {
    run_tokens(tokens, classes, text.as_bytes())
}

#[cfg(test)]
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let (tokens, classes) = tokenize(pattern);
    match_tokens(&tokens, &classes, text)
}

/// Normalize a CLI glob pattern into a relative slash-separated form.
/// Strips leading `/`, trailing `/`, `./` prefixes, `.` segments and repeated
/// `/`, so patterns like `/src/`, `src//main.rs` and `src/./main.rs` match the
/// same paths as `src` and `src/main.rs`. Backslash-escaped slashes are kept.
pub fn normalize_pattern(raw: &str) -> String {
    let mut segments: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            cur.push(c);
            if let Some(next) = chars.next() {
                cur.push(next);
            }
        } else if c == '/' {
            if !cur.is_empty() && cur != "." {
                segments.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() && cur != "." {
        segments.push(cur);
    }
    segments.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_match_matrix() {
        let cases: &[((&str, &str), bool)] = &[
            // Literals, wildcards and escaping.
            (("*.py", "main.py"), true),
            (("*.py", "src/main.py"), false),
            (("src/**.py", "src/a/b/main.py"), false),
            (("src/**.py", "src/ab.py"), true),
            (("src/?est.py", "src/test.py"), true),
            (("src/*.py", "src/a/main.py"), false),
            (("docs/guide.md", "docs/guide.md"), true),
            ((r"\!foo", "!foo"), true),
            (("a/*/c*", "a/b/cat"), true),
            (("a/*/c*", "a/b/c/d"), false),
            (("a*b*c", "a/x/b/y/c"), false),
            // Segment-boundary globstar.
            (("a/**/b", "a/b"), true),
            (("a/**/b", "a/x/b"), true),
            (("a/**/b", "a/x/y/b"), true),
            (("a/**/b", "a/x/b/c"), false),
            (("a/**/b", "a/xb"), false),
            (("**/foo.rs", "foo.rs"), true),
            (("**/foo.rs", "a/b/foo.rs"), true),
            (("**/foo.rs", "a/xfoo.rs"), false),
            (("docs/**", "docs/a/b.md"), true),
            (("docs/**", "docs"), false),
            // Character classes.
            (("*.[oa]", "main.o"), true),
            (("*.[oa]", "main.a"), true),
            (("*.[oa]", "main.c"), false),
            (("[Dd]ist", "Dist"), true),
            (("[Dd]ist", "dist"), true),
            (("file[!1-3].txt", "file4.txt"), true),
            (("file[!1-3].txt", "file2.txt"), false),
            (("file[!1-3].txt", "file/.txt"), false),
            (("a[b-d]c", "acc"), true),
            (("a[b-d]c", "aec"), false),
            ((r"[a\-z]", "-"), true),
            (("[unclosed", "[unclosed"), true),
            // Fast-path shapes must agree with the general NFA.
            (("*.rs", "main.rs"), true),
            (("*.rs", "a/b.rs"), false),
            (("*.rs", ".rs"), true),
            (("*", "abc"), true),
            (("*", "a/b"), false),
            (("src/main.rs", "src/main.rs"), true),
            (("src/main.rs", "src/other.rs"), false),
            (("*a/b", "x/a/b"), false),
            (("*a/b", "xa/b"), true),
            (("", ""), true),
            (("", "x"), false),
        ];
        for &((pattern, text), expected) in cases {
            assert_eq!(glob_match(pattern, text), expected, "{pattern} vs {text}");
            let parsed = Pattern::parse(pattern);
            let (tokens, classes) = tokenize(pattern);
            assert_eq!(
                parsed.matches(text),
                match_tokens(&tokens, &classes, text),
                "{pattern} vs {text}: fast path drifted from NFA"
            );
        }

        let long = format!("a/{}/b.rs", "x/".repeat(400));
        for (pattern, expected) in [("a/**/b.rs", true), ("a/*/b.rs", false)] {
            assert_eq!(glob_match(pattern, &long), expected, "{pattern}");
        }
    }

    #[test]
    fn normalize_pattern_matrix() {
        let cases: &[(&str, &str)] = &[
            ("./src/main.rs", "src/main.rs"),
            ("/src/main.rs", "src/main.rs"),
            ("src/", "src"),
            ("/src/", "src"),
            ("src//main.rs", "src/main.rs"),
            ("src/./main.rs", "src/main.rs"),
            ("./src/**", "src/**"),
            ("**/*.rs", "**/*.rs"),
            (r"a\/b/", r"a\/b"),
            ("/", ""),
        ];
        for &(raw, expected) in cases {
            assert_eq!(normalize_pattern(raw), expected, "{raw}");
            assert_eq!(Pattern::parse(raw).clean(), expected, "{raw}");
        }
    }

    #[test]
    fn prefix_probe_matrix() {
        let cases: &[((&str, &str), bool)] = &[
            (("src/*.rs", "src/"), true),
            (("src/*.rs", "src/sub/"), false),
            (("src/*.rs", "docs/"), false),
            (("**/workflows/*.yml", ".github/"), true),
            (("docs/**", "docs/"), true),
            (("docs/**", "docsx/"), false),
            (("src/main.rs", "src/"), true),
            (("src/main.rs", "src2/"), false),
            (("src/**/", "src/"), true),
            (("src/**", "src/"), true),
            (("src/**", "src/nested/"), true),
            (("src/**", "src/nested/deep/"), true),
            (("src/**", "docs/"), false),
            ((".github/**", ".github/"), true),
            ((".github/**", ".github/workflows/"), true),
        ];
        for &((pattern, prefix), expected) in cases {
            assert_eq!(
                Pattern::parse(pattern).matches_prefix(prefix),
                expected,
                "{pattern} on {prefix}"
            );
        }
    }
}
