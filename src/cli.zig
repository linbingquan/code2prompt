const std = @import("std");

pub const VERSION = @import("build_options").version;

pub const Options = struct {
    path: []const u8 = ".",
    includes: std.ArrayList([]const u8) = .empty,
    excludes: std.ArrayList([]const u8) = .empty,
    output_file: ?[]const u8 = null,
    clipboard: bool = false,
    staged: bool = false,
    hidden: bool = false,
    help: bool = false,
    version: bool = false,
};

pub fn printUsage(w: *std.Io.Writer) !void {
    try w.writeAll(
        \\Usage: code2prompt [PATH] [options]
        \\
        \\Convert a codebase into a single prompt for LLMs.
        \\
        \\Arguments:
        \\  PATH                     Directory to analyze (default: .)
        \\
        \\Options:
        \\  -i, --include PATTERN    Include files matching glob (repeatable or comma-separated)
        \\  -e, --exclude PATTERN    Exclude files matching glob (repeatable or comma-separated)
        \\  -O, --output-file FILE   Write prompt to FILE instead of stdout
        \\  -c, --clipboard          Copy prompt to system clipboard
        \\      --staged             Include staged git diff (alias: --diff)
        \\      --hidden             Accepted for compatibility; hidden files are included via -i
        \\  -h, --help               Show this help
        \\  -V, --version            Show version
        \\
        \\Patterns without '/' match file names at any depth; exclude wins over include.
        \\An explicit -i overrides hidden-file and build-dir skips (except .git/).
        \\Files ignored by .gitignore and binary files are skipped.
        \\
    );
}

fn addPatterns(allocator: std.mem.Allocator, list: *std.ArrayList([]const u8), value: []const u8) !void {
    var it = std.mem.splitScalar(u8, value, ',');
    while (it.next()) |raw| {
        const pattern = std.mem.trim(u8, raw, " \t");
        if (pattern.len > 0) try list.append(allocator, pattern);
    }
}

pub fn parse(allocator: std.mem.Allocator, argv: []const []const u8) !Options {
    var opts = Options{};
    var i: usize = 1;
    var positional_seen = false;

    while (i < argv.len) : (i += 1) {
        const arg = argv[i];
        if (std.mem.eql(u8, arg, "--")) {
            i += 1;
            while (i < argv.len) : (i += 1) {
                if (!positional_seen) {
                    opts.path = argv[i];
                    positional_seen = true;
                }
            }
            break;
        } else if (std.mem.eql(u8, arg, "-h") or std.mem.eql(u8, arg, "--help")) {
            opts.help = true;
        } else if (std.mem.eql(u8, arg, "-V") or std.mem.eql(u8, arg, "--version")) {
            opts.version = true;
        } else if (std.mem.eql(u8, arg, "-c") or std.mem.eql(u8, arg, "--clipboard")) {
            opts.clipboard = true;
        } else if (std.mem.eql(u8, arg, "--staged") or std.mem.eql(u8, arg, "--diff")) {
            opts.staged = true;
        } else if (std.mem.eql(u8, arg, "--hidden")) {
            // Accepted for compatibility with upstream code2prompt scripts.
            // Hidden files are included via explicit -i instead (see walker.zig).
            opts.hidden = true;
        } else if (std.mem.eql(u8, arg, "-i") or std.mem.eql(u8, arg, "--include")) {
            if (i + 1 >= argv.len) return error.MissingArgument;
            i += 1;
            try addPatterns(allocator, &opts.includes, argv[i]);
        } else if (std.mem.eql(u8, arg, "-e") or std.mem.eql(u8, arg, "--exclude")) {
            if (i + 1 >= argv.len) return error.MissingArgument;
            i += 1;
            try addPatterns(allocator, &opts.excludes, argv[i]);
        } else if (std.mem.eql(u8, arg, "-O") or std.mem.eql(u8, arg, "--output-file")) {
            if (i + 1 >= argv.len) return error.MissingArgument;
            i += 1;
            opts.output_file = argv[i];
        } else if (arg.len > 0 and arg[0] == '-') {
            std.debug.print("error: unknown option '{s}'\n", .{arg});
            return error.InvalidArguments;
        } else if (!positional_seen) {
            opts.path = arg;
            positional_seen = true;
        } else {
            std.debug.print("error: unexpected argument '{s}'\n", .{arg});
            return error.InvalidArguments;
        }
    }
    return opts;
}

test "parse -c and --clipboard" {
    const allocator = std.testing.allocator;
    var short = try parse(allocator, &.{ "code2prompt", ".", "-c" });
    defer {
        short.includes.deinit(allocator);
        short.excludes.deinit(allocator);
    }
    try std.testing.expect(short.clipboard);
    var long = try parse(allocator, &.{ "code2prompt", "-c", "--include", "*.zig" });
    defer {
        long.includes.deinit(allocator);
        long.excludes.deinit(allocator);
    }
    try std.testing.expect(long.clipboard);
    try std.testing.expect(long.includes.items.len == 1);
}

test "parse --staged and --diff aliases" {
    const allocator = std.testing.allocator;
    var a = try parse(allocator, &.{ "code2prompt", "--staged" });
    defer {
        a.includes.deinit(allocator);
        a.excludes.deinit(allocator);
    }
    try std.testing.expect(a.staged);
    var b = try parse(allocator, &.{ "code2prompt", "--diff" });
    defer {
        b.includes.deinit(allocator);
        b.excludes.deinit(allocator);
    }
    try std.testing.expect(b.staged);
}

test "parse --hidden is accepted as no-op alongside --staged/--diff" {
    const allocator = std.testing.allocator;
    var opts = try parse(allocator, &.{ "code2prompt", ".", "--hidden", "--diff", "-i", "src/main.zig" });
    defer {
        opts.includes.deinit(allocator);
        opts.excludes.deinit(allocator);
    }
    try std.testing.expect(opts.hidden);
    try std.testing.expect(opts.staged);
    try std.testing.expect(opts.includes.items.len == 1);
}
