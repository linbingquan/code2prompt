const std = @import("std");

/// Returns the staged diff (HEAD -> index) for path; errors out if git fails.
pub fn stagedDiff(allocator: std.mem.Allocator, io: std.Io, path: []const u8) ![]u8 {
    const check = std.process.run(allocator, io, .{
        .argv = &.{ "git", "-C", path, "rev-parse", "--is-inside-work-tree" },
        .stderr_limit = .limited(64 * 1024),
        .stdout_limit = .limited(64 * 1024),
    }) catch |err| switch (err) {
        error.FileNotFound => return error.GitNotAvailable,
        else => return err,
    };
    if (!check.term.success()) return error.NotAGitRepository;
    const inside = std.mem.trim(u8, check.stdout, " \t\r\n");
    if (!std.mem.eql(u8, inside, "true")) return error.NotAGitRepository;

    const result = std.process.run(allocator, io, .{
        .argv = &.{ "git", "-C", path, "diff", "--staged" },
        .stderr_limit = .limited(1024 * 1024),
        .stdout_limit = .limited(64 * 1024 * 1024),
    }) catch |err| switch (err) {
        error.FileNotFound => return error.GitNotAvailable,
        else => return err,
    };

    if (!result.term.success()) {
        const msg = std.mem.trim(u8, result.stderr, " \t\r\n");
        if (msg.len > 0) {
            std.debug.print("error: git diff --staged failed: {s}\n", .{msg});
        }
        return error.GitDiffFailed;
    }
    return result.stdout;
}
