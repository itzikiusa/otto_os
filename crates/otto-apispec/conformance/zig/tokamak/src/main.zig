const std = @import("std");
const tk = @import("tokamak");
const app = @import("routes.zig");

pub fn main(init: std.process.Init) !void {
    const port = try std.fmt.parseInt(u16, init.environ_map.get("PORT") orelse "8080", 10);
    const routes = app.all(init.environ_map);

    var server = try tk.Server.init(init.io, init.gpa, &routes, .{ .listen = .{ .port = port } });
    defer server.deinit();
    try server.start();
}
