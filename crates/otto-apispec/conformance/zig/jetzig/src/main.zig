const std = @import("std");
const jetzig = @import("jetzig");

pub const routes = @import("routes");
pub const static = @import("static");

pub const jetzig_options = struct {
    pub const middleware: []const type = &.{@import("app/middleware/Health.zig")};
};

pub fn init(app: *jetzig.App) !void {
    app.route(.GET, "/keepers/:id/lamps", @import("app/views/keepers.zig"), .lamps);
    app.route(.POST, "/keepers/:id/leave", @import("app/views/keepers.zig"), .leave);
    app.route(.GET, "/logs/:args*", @import("app/views/keepers.zig"), .logs);
    app.route(.PATCH, "/signals/all", @import("app/views/keepers.zig"), .silence);
}

pub fn main() !void {
    const allocator = std.heap.c_allocator;
    var app = try jetzig.init(allocator);
    defer app.deinit();
    try app.start(routes, .{});
}
