const std = @import("std");
const tk = @import("tokamak");
const app = @import("routes.zig");

/// For run.sh: writes the route tree the server is given, then serves it.
pub fn main(init: std.process.Init) !void {
    const port = try std.fmt.parseInt(u16, init.environ_map.get("PORT").?, 10);
    const routes = app.all(init.environ_map);

    var out: std.Io.Writer.Allocating = .init(init.gpa);
    defer out.deinit();
    try walk(init.arena.allocator(), &out.writer, "", &routes);
    try std.Io.Dir.cwd().writeFile(init.io, .{ .sub_path = "routes.tsv", .data = out.written() });

    var server = try tk.Server.init(init.io, init.gpa, &routes, .{ .listen = .{ .port = port } });
    defer server.deinit();
    try server.start();
}

fn walk(arena: std.mem.Allocator, out: *std.Io.Writer, prefix: []const u8, routes: []const tk.Route) !void {
    for (routes) |route| {
        const base = try std.mem.concat(arena, u8, &.{ prefix, route.prefix orelse "" });
        try walk(arena, out, base, route.children);
        const path = route.path orelse continue;
        const folder = route.metadata == null and std.mem.endsWith(u8, path, "*");
        try out.print("{s}\t{s}{s}\t{s}\n", .{ @tagName(route.method.?), base, path, if (folder) "static" else if (std.mem.eql(u8, path, "/openapi.json")) "implicit" else "" });
    }
}
