const std = @import("std");
const FileEntry = @import("walker.zig").FileEntry;

const Node = struct {
    name: []const u8,
    is_dir: bool,
    children: std.ArrayList(*Node) = .empty,
};

fn findChild(node: *Node, name: []const u8) ?*Node {
    for (node.children.items) |child| {
        if (std.mem.eql(u8, child.name, name)) return child;
    }
    return null;
}

fn addPath(allocator: std.mem.Allocator, root: *Node, path: []const u8) !void {
    var current = root;
    var start: usize = 0;
    while (start <= path.len) {
        const pos = std.mem.indexOfScalarPos(u8, path, start, '/') orelse path.len;
        const part = path[start..pos];
        if (part.len > 0) {
            const child = findChild(current, part) orelse blk: {
                const created = try allocator.create(Node);
                created.* = .{ .name = part, .is_dir = pos < path.len };
                try current.children.append(allocator, created);
                break :blk created;
            };
            current = child;
        }
        if (pos == path.len) break;
        start = pos + 1;
    }
}

fn nodeLessThan(_: void, a: *Node, b: *Node) bool {
    if (a.is_dir != b.is_dir) return a.is_dir;
    return std.mem.order(u8, a.name, b.name) == .lt;
}

fn sortTree(node: *Node) void {
    std.mem.sort(*Node, node.children.items, {}, nodeLessThan);
    for (node.children.items) |child| sortTree(child);
}

fn renderTree(w: *std.Io.Writer, allocator: std.mem.Allocator, node: *Node, prefix: []const u8) !void {
    for (node.children.items, 0..) |child, i| {
        const last = i + 1 == node.children.items.len;
        try w.print("{s}{s}{s}\n", .{ prefix, if (last) "└── " else "├── ", child.name });
        if (child.is_dir) {
            const next_prefix = try std.fmt.allocPrint(allocator, "{s}{s}", .{ prefix, if (last) "    " else "│   " });
            try renderTree(w, allocator, child, next_prefix);
        }
    }
}

/// Fence is longer than the longest backtick run so embedded backticks cannot close the block early.
pub fn fenceFor(allocator: std.mem.Allocator, content: []const u8) ![]u8 {
    var longest: usize = 0;
    var current: usize = 0;
    for (content) |byte| {
        if (byte == '`') {
            current += 1;
            if (current > longest) longest = current;
        } else {
            current = 0;
        }
    }
    const len = @max(longest + 1, 3);
    const fence = try allocator.alloc(u8, len);
    @memset(fence, '`');
    return fence;
}

fn writeFenced(w: *std.Io.Writer, allocator: std.mem.Allocator, content: []const u8, language: []const u8) !void {
    const fence = try fenceFor(allocator, content);
    try w.print("{s}{s}\n{s}", .{ fence, language, content });
    if (content.len == 0 or content[content.len - 1] != '\n') try w.writeAll("\n");
    try w.print("{s}\n", .{fence});
}

pub fn renderPrompt(allocator: std.mem.Allocator, root: []const u8, files: []const FileEntry, diff: ?[]const u8) ![]u8 {
    var out = std.Io.Writer.Allocating.init(allocator);
    const w = &out.writer;

    try w.print("Project Path: {s}\n\nSource Tree:\n\n```txt\n", .{root});

    var tree = Node{ .name = "", .is_dir = true };
    for (files) |file| try addPath(allocator, &tree, file.path);
    sortTree(&tree);
    try renderTree(w, allocator, &tree, "");

    try w.writeAll("```\n\n");
    for (files) |file| {
        try w.print("`{s}`:\n\n", .{file.path});
        try writeFenced(w, allocator, file.content, file.extension);
        try w.writeAll("\n");
    }

    if (diff) |d| {
        if (d.len > 0) {
            try w.writeAll("Git Staged:\n\n");
            try writeFenced(w, allocator, d, "diff");
            try w.writeAll("\n");
        }
    }
    return out.toOwnedSlice();
}

test "render prompt contains tree, paths and code fences" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();
    const files = [_]FileEntry{
        .{ .path = "src/main.zig", .extension = "zig", .content = "hello" },
        .{ .path = "docs/guide.md", .extension = "md", .content = "guide" },
    };
    const prompt = try renderPrompt(allocator, "/tmp/demo", &files, null);
    try std.testing.expect(std.mem.indexOf(u8, prompt, "Project Path: /tmp/demo") != null);
    try std.testing.expect(std.mem.indexOf(u8, prompt, "├── docs") != null);
    try std.testing.expect(std.mem.indexOf(u8, prompt, "└── src") != null);
    try std.testing.expect(std.mem.indexOf(u8, prompt, "`src/main.zig`:\n\n```zig\nhello\n```") != null);
}

test "fence grows to contain embedded backticks" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();
    const files = [_]FileEntry{
        .{ .path = "README.md", .extension = "md", .content = "text\n```\ncode\n```\nend" },
        .{ .path = "diff.txt", .extension = "txt", .content = "````\nmore" },
    };
    const prompt = try renderPrompt(allocator, "/tmp/demo", &files, null);
    try std.testing.expect(std.mem.indexOf(u8, prompt, "````md\ntext\n```\ncode\n```\nend\n````") != null);
    try std.testing.expect(std.mem.indexOf(u8, prompt, "`````txt\n````\nmore\n`````") != null);
}

test "render diff section only when non-empty" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();
    const files = [_]FileEntry{.{ .path = "a.txt", .extension = "txt", .content = "x" }};
    const with_diff = try renderPrompt(allocator, "/tmp/demo", &files, "+added line\n");
    try std.testing.expect(std.mem.indexOf(u8, with_diff, "Git Staged:\n\n```diff\n+added line\n```") != null);
    const no_diff = try renderPrompt(allocator, "/tmp/demo", &files, "");
    try std.testing.expect(std.mem.indexOf(u8, no_diff, "Git Staged:") == null);
}
