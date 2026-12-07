const std = @import("std");
const cli = @import("cli.zig");
const walker = @import("walker.zig");
const render = @import("render.zig");
const clipboard = @import("clipboard.zig");
const gitdiff = @import("gitdiff.zig");

pub fn main(init: std.process.Init) !void {
    var arena = std.heap.ArenaAllocator.init(init.gpa);
    defer arena.deinit();
    const allocator = arena.allocator();

    var args_it = try init.minimal.args.iterateAllocator(allocator);
    defer args_it.deinit();
    var argv: std.ArrayList([]const u8) = .empty;
    while (args_it.next()) |arg| try argv.append(allocator, arg);

    const opts = cli.parse(allocator, argv.items) catch |err| {
        var stderr_buf: [4096]u8 = undefined;
        var stderr_writer = std.Io.File.stderr().writer(init.io, &stderr_buf);
        try cli.printUsage(&stderr_writer.interface);
        try stderr_writer.interface.flush();
        std.process.exit(if (err == error.MissingArgument) 2 else 1);
    };

    var stdout_buf: [8192]u8 = undefined;
    var stdout_writer = std.Io.File.stdout().writer(init.io, &stdout_buf);
    const out = &stdout_writer.interface;

    if (opts.help) {
        try cli.printUsage(out);
        try out.flush();
        return;
    }
    if (opts.version) {
        try out.print("code2prompt {s}\n", .{cli.VERSION});
        try out.flush();
        return;
    }

    const files = walker.collect(allocator, init.io, opts.path, .{
        .includes = opts.includes.items,
        .excludes = opts.excludes.items,
    }) catch |err| {
        std.debug.print("error: cannot analyze '{s}': {s}\n", .{ opts.path, @errorName(err) });
        std.process.exit(1);
    };

    var diff: ?[]const u8 = null;
    if (opts.staged) {
        diff = gitdiff.stagedDiff(allocator, init.io, opts.path) catch |err| {
            switch (err) {
                error.GitNotAvailable => std.debug.print("error: git not found in PATH\n", .{}),
                error.NotAGitRepository => std.debug.print("error: '{s}' is not inside a git repository\n", .{opts.path}),
                error.GitDiffFailed => {}, // details already printed by gitdiff.zig
                else => std.debug.print("error: cannot get staged diff: {s}\n", .{@errorName(err)}),
            }
            std.process.exit(1);
        };
    }

    const prompt = try render.renderPrompt(allocator, opts.path, files.items, diff);

    // Heuristic estimate on stderr; stdout and the clipboard must stay clean.
    const estimated_tokens = (prompt.len + 3) / 4;
    std.debug.print("Estimated tokens: ~{d}\n", .{estimated_tokens});

    if (opts.output_file) |path| {
        std.Io.Dir.cwd().writeFile(init.io, .{ .sub_path = path, .data = prompt }) catch |err| {
            std.debug.print("error: cannot write '{s}': {s}\n", .{ path, @errorName(err) });
            std.process.exit(1);
        };
    }

    if (opts.clipboard) {
        if (!clipboard.copy(init.io, prompt)) {
            std.debug.print("error: no working clipboard tool found (tried wl-copy, xclip, xsel, pbcopy, clip)\n", .{});
            std.process.exit(1);
        }
        std.debug.print("Copied prompt to clipboard ({d} bytes)\n", .{prompt.len});
    } else if (opts.output_file == null) {
        try out.writeAll(prompt);
        try out.flush();
    }
}
