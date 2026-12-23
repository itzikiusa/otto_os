const std = @import("std");
const httpz = @import("httpz");
const App = @import("App.zig");

const Kind = enum { corn, water };

const Sail = struct {
    colour: []const u8,
    metres: f32,
};

const Mill = struct {
    id: u32,
    name: []const u8,
    kind: Kind,
    sails: []const Sail,
    note: ?[]const u8 = null,
};

const Rename = struct { name: []const u8 };

pub fn list(_: *App, req: *httpz.Request, res: *httpz.Response) !void {
    const query = try req.query();
    const page = try std.fmt.parseInt(u32, query.get("page") orelse "1", 10);
    const name = query.get("name") orelse "Old Bess";
    const trace = req.header("x-trace-id") orelse "";
    const full = try std.fmt.allocPrint(res.arena, "{s}{s}", .{ name, trace });
    try res.json(&[_]Mill{sample(page, full)}, .{});
}

pub fn create(_: *App, req: *httpz.Request, res: *httpz.Response) !void {
    const mill = (try body(Mill, req, res)) orelse return;
    res.status = 201;
    try res.json(mill, .{});
}

pub fn show(_: *App, req: *httpz.Request, res: *httpz.Response) !void {
    const id = std.fmt.parseInt(u32, req.param("id").?, 10) catch 0;
    if (id == 0) {
        res.status = 404;
        return res.json(.{ .message = "no such mill" }, .{});
    }
    try res.json(sample(id, "Old Bess"), .{});
}

pub fn replace(_: *App, req: *httpz.Request, res: *httpz.Response) !void {
    var mill = (try body(Mill, req, res)) orelse return;
    mill.id = try std.fmt.parseInt(u32, req.param("id").?, 10);
    try res.json(mill, .{});
}

pub fn remove(_: *App, _: *httpz.Request, res: *httpz.Response) !void {
    res.status = 204;
}

pub fn rename(_: *App, req: *httpz.Request, res: *httpz.Response) !void {
    const change = (try body(Rename, req, res)) orelse return;
    try res.json(.{ .id = req.param("id").?, .name = change.name }, .{});
}

pub fn spot(_: *App, req: *httpz.Request, res: *httpz.Response) !void {
    try res.json(.{ .row = req.param("row").?, .spot = req.param("spot").? }, .{});
}

fn body(comptime T: type, req: *httpz.Request, res: *httpz.Response) !?T {
    if (req.json(T) catch null) |value| return value;
    res.status = 400;
    try res.json(.{ .message = "bad body" }, .{});
    return null;
}

fn sample(id: u32, name: []const u8) Mill {
    return .{ .id = id, .name = name, .kind = .corn, .sails = &.{.{ .colour = "white", .metres = 9.5 }} };
}
