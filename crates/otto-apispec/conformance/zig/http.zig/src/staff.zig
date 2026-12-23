const httpz = @import("httpz");
const App = @import("App.zig");

const Shift = struct { driver: []const u8, hours: u8 };

pub fn rota(_: *App, _: *httpz.Request, res: *httpz.Response) !void {
    try res.json(&[_]Shift{.{ .driver = "Bo", .hours = 8 }}, .{});
}

pub fn dismiss(_: *App, _: *httpz.Request, res: *httpz.Response) !void {
    res.status = 204;
}

pub fn coins(_: *App, _: *httpz.Request, res: *httpz.Response) !void {
    try res.json(.{ .coins = 3 }, .{});
}
