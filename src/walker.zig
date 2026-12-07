const std = @import("std");

const Allocator = std.mem.Allocator;
const Io = std.Io;
const Dir = Io.Dir;

pub const FileEntry = struct {
    path: []const u8,
    extension: []const u8,
    content: []const u8,
};

pub const Options = struct {
    includes: []const []const u8 = &.{},
    excludes: []const []const u8 = &.{},
    respect_gitignore: bool = true,
};

const Rule = struct {
    pattern: []const u8,
    negated: bool = false,
    dir_only: bool = false,
    has_slash: bool = false,
};

/// Glob matcher supporting `*` (any chars except '/'), `?` (one char except '/')
/// and `**` (any chars including '/').
pub fn globMatch(pattern: []const u8, text: []const u8) bool {
    var p: usize = 0;
    var t: usize = 0;
    var star_p: ?usize = null;
    var star_t: usize = 0;
    var star_cross = false;

    while (t < text.len) {
        if (p < pattern.len and (pattern[p] == text[t] or (pattern[p] == '?' and text[t] != '/'))) {
            p += 1;
            t += 1;
        } else if (p < pattern.len and pattern[p] == '*') {
            if (p + 1 < pattern.len and pattern[p + 1] == '*') {
                star_cross = true;
                p += 2;
                while (p < pattern.len and pattern[p] == '*') p += 1;
            } else {
                star_cross = false;
                p += 1;
            }
            star_p = p;
            star_t = t;
        } else if (star_p) |sp| {
            if (!star_cross and text[star_t] == '/') return false;
            star_t += 1;
            t = star_t;
            p = sp;
        } else {
            return false;
        }
    }
    while (p < pattern.len and pattern[p] == '*') p += 1;
    return p == pattern.len;
}

fn matchRule(rule: Rule, rel: []const u8, is_dir: bool) bool {
    if (rule.dir_only and !is_dir) return false;
    var pattern = rule.pattern;
    if (pattern.len > 0 and pattern[0] == '/') pattern = pattern[1..];
    if (rule.has_slash) return globMatch(pattern, rel);
    return globMatch(pattern, std.fs.path.basename(rel)) or globMatch(pattern, rel);
}

/// Last matching .gitignore rule wins; `!` rules re-include.
pub fn isIgnored(rules: []const Rule, rel: []const u8, is_dir: bool) bool {
    var ignored = false;
    for (rules) |rule| {
        if (matchRule(rule, rel, is_dir)) ignored = !rule.negated;
    }
    return ignored;
}

fn matchesAny(patterns: []const []const u8, rel: []const u8) bool {
    for (patterns) |raw| {
        var pattern = raw;
        if (std.mem.startsWith(u8, pattern, "./")) pattern = pattern[2..];
        if (pattern.len == 0) continue;
        if (std.mem.indexOfScalar(u8, pattern, '/') != null) {
            if (globMatch(pattern, rel)) return true;
        } else if (globMatch(pattern, std.fs.path.basename(rel))) {
            return true;
        }
    }
    return false;
}

fn loadGitignore(allocator: Allocator, io: Io, root: Dir) ![]Rule {
    const content = root.readFileAlloc(io, ".gitignore", allocator, .limited(4 * 1024 * 1024)) catch |err| switch (err) {
        error.FileNotFound => return &.{},
        else => return err,
    };

    var rules: std.ArrayList(Rule) = .empty;
    var lines = std.mem.splitScalar(u8, content, '\n');
    while (lines.next()) |raw_line| {
        var line = std.mem.trim(u8, raw_line, " \t\r");
        if (line.len == 0 or line[0] == '#') continue;
        var negated = false;
        if (line[0] == '!') {
            negated = true;
            line = line[1..];
        }
        if (line.len == 0) continue;
        var dir_only = false;
        if (line[line.len - 1] == '/') {
            dir_only = true;
            line = line[0 .. line.len - 1];
        }
        if (line.len == 0) continue;
        try rules.append(allocator, .{
            .pattern = line,
            .negated = negated,
            .dir_only = dir_only,
            .has_slash = std.mem.indexOfScalar(u8, line, '/') != null,
        });
    }
    return rules.items;
}

const build_dirs = [_][]const u8{
    "node_modules", "target", "zig-out", ".zig-cache", "zig-cache",
};

fn pathHasComponent(rel: []const u8, target: []const u8) bool {
    var it = std.mem.splitScalar(u8, rel, '/');
    while (it.next()) |part| {
        if (std.mem.eql(u8, part, target)) return true;
    }
    return false;
}

/// Hidden components and dependency/build-artifact directories are skipped by
/// default. `.git` is handled separately and is always skipped.
fn isDefaultSkipped(rel: []const u8) bool {
    var it = std.mem.splitScalar(u8, rel, '/');
    while (it.next()) |part| {
        if (part.len == 0) continue;
        if (part[0] == '.') return true;
        for (build_dirs) |dir| {
            if (std.mem.eql(u8, part, dir)) return true;
        }
    }
    return false;
}

/// True when an include pattern explicitly names this path, a descendant of
/// it, or an ancestor directory of it. Such paths bypass the default skip.
pub fn explicitlyIncluded(patterns: []const []const u8, rel: []const u8) bool {
    for (patterns) |raw| {
        var p = raw;
        if (std.mem.startsWith(u8, p, "./")) p = p[2..];
        if (p.len == 0) continue;
        if (std.mem.eql(u8, p, rel)) return true;
        if (p.len > rel.len and std.mem.startsWith(u8, p, rel) and p[rel.len] == '/') return true;
        if (rel.len > p.len and std.mem.startsWith(u8, rel, p) and rel[p.len] == '/') return true;
    }
    return false;
}

fn shouldSkipDir(rel: []const u8, opts: Options, rules: []const Rule) bool {
    if (pathHasComponent(rel, ".git")) return true;
    if (matchesAny(opts.excludes, rel)) return true;
    if (isDefaultSkipped(rel) and !explicitlyIncluded(opts.includes, rel)) return true;
    if (opts.respect_gitignore and isIgnored(rules, rel, true)) return true;
    return false;
}

fn shouldSkipFile(rel: []const u8, opts: Options, rules: []const Rule) bool {
    if (pathHasComponent(rel, ".git")) return true;
    if (matchesAny(opts.excludes, rel)) return true;
    const explicit = explicitlyIncluded(opts.includes, rel) or matchesAny(opts.includes, rel);
    if (isDefaultSkipped(rel) and !explicit) return true;
    if (opts.includes.len > 0 and !explicit) return true;
    if (opts.respect_gitignore and isIgnored(rules, rel, false)) return true;
    return false;
}

/// Infers a language tag from a leading shebang, used only for extensionless files.
fn shebangLanguage(content: []const u8) []const u8 {
    if (!std.mem.startsWith(u8, content, "#!")) return "";
    const end = std.mem.indexOfAny(u8, content, "\r\n") orelse content.len;
    var line = std.mem.trim(u8, content[0..end], " \t");
    line = std.mem.trimStart(u8, line[2..], " \t");
    if (line.len == 0) return "";

    var it = std.mem.tokenizeAny(u8, line, " \t");
    const first = it.next() orelse return "";
    var name = std.fs.path.basename(first);

    if (std.mem.eql(u8, name, "env")) {
        var found = false;
        while (it.next()) |tok| {
            if (tok.len > 0 and tok[0] == '-') continue;
            name = std.fs.path.basename(tok);
            found = true;
            break;
        }
        if (!found) return "";
    }

    const map = [_]struct { from: []const u8, to: []const u8 }{
        .{ .from = "bash", .to = "bash" },
        .{ .from = "sh", .to = "bash" },
        .{ .from = "zsh", .to = "bash" },
        .{ .from = "ksh", .to = "bash" },
        .{ .from = "fish", .to = "bash" },
        .{ .from = "dash", .to = "bash" },
        .{ .from = "python", .to = "python" },
        .{ .from = "python2", .to = "python" },
        .{ .from = "python3", .to = "python" },
        .{ .from = "pypy", .to = "python" },
        .{ .from = "pypy3", .to = "python" },
        .{ .from = "node", .to = "javascript" },
        .{ .from = "nodejs", .to = "javascript" },
        .{ .from = "ruby", .to = "ruby" },
        .{ .from = "perl", .to = "perl" },
        .{ .from = "php", .to = "php" },
        .{ .from = "lua", .to = "lua" },
        .{ .from = "awk", .to = "awk" },
        .{ .from = "gawk", .to = "awk" },
        .{ .from = "pwsh", .to = "powershell" },
        .{ .from = "powershell", .to = "powershell" },
        .{ .from = "deno", .to = "typescript" },
        .{ .from = "ts-node", .to = "typescript" },
    };
    for (map) |m| {
        if (std.mem.eql(u8, name, m.from)) return m.to;
    }
    return name;
}

fn isBinary(content: []const u8) bool {
    for (content[0..@min(content.len, 1024)]) |byte| {
        if (byte == 0) return true;
    }
    return false;
}

fn entryLessThan(_: void, a: FileEntry, b: FileEntry) bool {
    return std.mem.order(u8, a.path, b.path) == .lt;
}

pub fn collect(allocator: Allocator, io: Io, root_path: []const u8, opts: Options) !std.ArrayList(FileEntry) {
    var root = try Dir.cwd().openDir(io, root_path, .{ .iterate = true, .follow_symlinks = false });
    defer root.close(io);

    const rules = if (opts.respect_gitignore) try loadGitignore(allocator, io, root) else &.{};

    var walker = try root.walk(allocator);
    defer walker.deinit();

    var files: std.ArrayList(FileEntry) = .empty;
    while (try walker.next(io)) |entry| {
        const rel = try allocator.dupe(u8, entry.path);
        switch (entry.kind) {
            .directory => {
                if (shouldSkipDir(rel, opts, rules)) walker.leave(io);
            },
            .file => {
                if (shouldSkipFile(rel, opts, rules)) continue;
                const content = root.readFileAlloc(io, rel, allocator, .limited(8 * 1024 * 1024)) catch |err| switch (err) {
                    error.FileNotFound, error.AccessDenied, error.IsDir, error.StreamTooLong, error.InputOutput => continue,
                    else => return err,
                };
                if (isBinary(content)) continue;
                const ext = std.fs.path.extension(rel);
                const language = if (ext.len > 0) ext[1..] else shebangLanguage(content);
                try files.append(allocator, .{
                    .path = rel,
                    .extension = language,
                    .content = content,
                });
            },
            else => {},
        }
    }
    std.mem.sort(FileEntry, files.items, {}, entryLessThan);
    return files;
}

test "shebang language detection" {
    try std.testing.expectEqualStrings("bash", shebangLanguage("#!/usr/bin/env bash\necho hi\n"));
    try std.testing.expectEqualStrings("bash", shebangLanguage("#!/bin/sh\n"));
    try std.testing.expectEqualStrings("bash", shebangLanguage("#!/usr/bin/env -S bash -x\n"));
    try std.testing.expectEqualStrings("python", shebangLanguage("#!/usr/bin/env python3\n"));
    try std.testing.expectEqualStrings("python", shebangLanguage("#!/usr/bin/python\n"));
    try std.testing.expectEqualStrings("javascript", shebangLanguage("#!/usr/bin/node\n"));
    try std.testing.expectEqualStrings("typescript", shebangLanguage("#!/usr/bin/env ts-node\n"));
    try std.testing.expectEqualStrings("Rscript", shebangLanguage("#!/usr/bin/Rscript\n"));
    try std.testing.expectEqualStrings("", shebangLanguage("#!/usr/bin/env\n"));
    try std.testing.expectEqualStrings("", shebangLanguage("echo hi\n"));
    try std.testing.expectEqualStrings("", shebangLanguage(""));
}

test "glob matching" {
    try std.testing.expect(globMatch("*.zig", "main.zig"));
    try std.testing.expect(!globMatch("*.zig", "src/main.zig"));
    try std.testing.expect(matchesAny(&[_][]const u8{"*.zig"}, "src/main.zig"));
    try std.testing.expect(!globMatch("*.zig", "src/main.rs"));
    try std.testing.expect(globMatch("src/**.zig", "src/a/b/main.zig"));
    try std.testing.expect(globMatch("src/?est.zig", "src/test.zig"));
    try std.testing.expect(!globMatch("src/*.zig", "src/a/main.zig"));
    try std.testing.expect(globMatch("docs/guide.md", "docs/guide.md"));
}

test "gitignore rules: last match wins and negation re-includes" {
    const rules = [_]Rule{
        .{ .pattern = "*.log", .has_slash = false },
        .{ .pattern = "keep.log", .negated = true, .has_slash = false },
        .{ .pattern = "build", .dir_only = true, .has_slash = false },
    };
    try std.testing.expect(isIgnored(&rules, "build.log", false));
    try std.testing.expect(!isIgnored(&rules, "keep.log", false));
    try std.testing.expect(isIgnored(&rules, "build", true));
    try std.testing.expect(!isIgnored(&rules, "src/main.zig", false));
}

test "default skip: hidden paths and build dirs; explicit -i overrides" {
    try std.testing.expect(isDefaultSkipped(".env"));
    try std.testing.expect(isDefaultSkipped(".github/workflows/ci.yml"));
    try std.testing.expect(isDefaultSkipped("node_modules"));
    try std.testing.expect(isDefaultSkipped("node_modules/foo/bar.js"));
    try std.testing.expect(isDefaultSkipped("target/debug/main"));
    try std.testing.expect(isDefaultSkipped("zig-out/bin/app"));
    try std.testing.expect(!isDefaultSkipped("src/main.zig"));

    try std.testing.expect(explicitlyIncluded(&.{"node_modules/foo/bar.js"}, "node_modules"));
    try std.testing.expect(explicitlyIncluded(&.{"node_modules/foo/bar.js"}, "node_modules/foo/bar.js"));
    try std.testing.expect(explicitlyIncluded(&.{".github/workflows/ci.yml"}, ".github"));
    try std.testing.expect(explicitlyIncluded(&.{"node_modules"}, "node_modules/foo/bar.js"));
    try std.testing.expect(!explicitlyIncluded(&.{"src/main.zig"}, "node_modules"));

    try std.testing.expect(pathHasComponent(".git/config", ".git"));
    try std.testing.expect(pathHasComponent("a/.git/objects", ".git"));
    try std.testing.expect(!pathHasComponent(".gitignore", ".git"));
    try std.testing.expect(!pathHasComponent("src/git/main.zig", ".git"));
}
