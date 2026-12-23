const std = @import("std");
const zap = @import("zap");

const Crates = @This();

const Bag = struct { grain: []const u8, kilos: f32 };
const Crate = struct { id: u32, label: []const u8, bags: []const Bag, sealed: bool };

path: []const u8,
error_strategy: zap.Endpoint.ErrorStrategy = .log_to_console,
gpa: std.mem.Allocator,

pub fn init(gpa: std.mem.Allocator, path: []const u8) Crates {
    return .{ .path = path, .gpa = gpa };
}

/// All crates, or one of them below the path.
pub fn get(self: *Crates, r: zap.Request) !void {
    if (r.path.?.len == self.path.len) return send(r, &[_]Crate{sample(1)});
    const id = self.idOf(r) orelse return refuse(r, .not_found, "no such crate");
    try send(r, sample(id));
}

pub fn post(self: *Crates, r: zap.Request) !void {
    const crate = self.read(r) orelse return refuse(r, .bad_request, "bad body");
    defer crate.deinit();
    r.setStatus(.created);
    try send(r, crate.value);
}

pub fn put(self: *Crates, r: zap.Request) !void {
    const crate = self.read(r) orelse return refuse(r, .bad_request, "bad body");
    defer crate.deinit();
    try send(r, crate.value);
}

pub fn delete(_: *Crates, r: zap.Request) !void {
    r.setStatus(.no_content);
    r.markAsFinished(true);
}

pub fn options(_: *Crates, r: zap.Request) !void {
    try r.setHeader("Allow", "GET, POST, PUT, DELETE");
    r.setStatus(.no_content);
    r.markAsFinished(true);
}

fn idOf(self: *Crates, r: zap.Request) ?u32 {
    const rest = r.path.?[self.path.len..];
    if (rest.len < 2 or rest[0] != '/') return null;
    const id = std.fmt.parseUnsigned(u32, rest[1..], 10) catch return null;
    return if (id == 0) null else id;
}

fn read(self: *Crates, r: zap.Request) ?std.json.Parsed(Crate) {
    const body = r.body orelse return null;
    return std.json.parseFromSlice(Crate, self.gpa, body, .{ .ignore_unknown_fields = true }) catch null;
}

fn send(r: zap.Request, value: anytype) !void {
    var buf: [1024]u8 = undefined;
    try r.sendJson(try zap.util.stringifyBuf(&buf, value, .{}));
}

fn refuse(r: zap.Request, status: zap.http.StatusCode, message: []const u8) !void {
    r.setStatus(status);
    try send(r, .{ .message = message });
}

fn sample(id: u32) Crate {
    return .{ .id = id, .label = "sea salt", .bags = &.{.{ .grain = "fine", .kilos = 2.5 }}, .sealed = true };
}
