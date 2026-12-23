const std = @import("std");
const jetzig = @import("jetzig");
const main = @import("main.zig");

/// For run.sh: writes the generated routes and the custom ones.
pub fn write(app: *jetzig.App) !void {
    const file = try std.fs.cwd().createFile("routes.tsv", .{});
    defer file.close();
    var buffer: [512]u8 = undefined;
    for (main.routes.routes) |route| {
        const method, const rest = switch (route.action) {
            .index => .{ "GET", "" },
            .new => .{ "GET", "" }, // the path already ends in /new, and for edit in /edit
            .edit => .{ "GET", "/:id/edit" },
            .get => .{ "GET", "/:id" },
            .post => .{ "POST", "" },
            .put => .{ "PUT", "/:id" },
            .patch => .{ "PATCH", "/:id" },
            .delete => .{ "DELETE", "/:id" },
            .custom => unreachable,
        };
        const path = if (route.action == .edit) route.uri_path[0 .. route.uri_path.len - "/edit".len] else route.uri_path;
        try file.writeAll(try std.fmt.bufPrint(&buffer, "{s}\t{s}{s}\n", .{ method, path, rest }));
    }
    try main.init(app);
    for (app.custom_routes.items) |route| {
        try file.writeAll(try std.fmt.bufPrint(&buffer, "{s}\t{s}\n", .{ @tagName(route.method), route.uri_path }));
    }
    app.custom_routes.clearRetainingCapacity();
}
