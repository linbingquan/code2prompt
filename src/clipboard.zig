const std = @import("std");
const builtin = @import("builtin");

const Tool = struct {
    argv: []const []const u8,
};

/// Clipboard backends per platform; on Linux: wl-copy (Wayland) then xclip/xsel (X11).
fn tools() []const Tool {
    return switch (builtin.os.tag) {
        .linux => &[_]Tool{
            .{ .argv = &.{"wl-copy"} },
            .{ .argv = &.{ "xclip", "-selection", "clipboard" } },
            .{ .argv = &.{ "xsel", "--clipboard", "--input" } },
        },
        .macos => &[_]Tool{.{ .argv = &.{"pbcopy"} }},
        .windows => &[_]Tool{.{ .argv = &.{"clip"} }},
        else => &.{},
    };
}

fn spawnFailed(err: anyerror) bool {
    return err == error.FileNotFound or err == error.AccessDenied or err == error.InvalidExe;
}

pub fn copy(io: std.Io, text: []const u8) bool {
    for (tools()) |tool| {
        var child = std.process.spawn(io, .{
            .argv = tool.argv,
            .stdin = .pipe,
            .stdout = .ignore,
            .stderr = .ignore,
        }) catch |err| {
            if (spawnFailed(err)) continue;
            return false;
        };

        const stdin = child.stdin.?;
        stdin.writeStreamingAll(io, text) catch {
            stdin.close(io);
            child.stdin = null;
            child.kill(io);
            continue;
        };
        stdin.close(io);
        child.stdin = null;

        const term = child.wait(io) catch {
            child.kill(io);
            continue;
        };
        if (term.success()) return true;
    }
    return false;
}
