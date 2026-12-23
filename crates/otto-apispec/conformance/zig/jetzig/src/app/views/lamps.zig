const std = @import("std");
const jetzig = @import("jetzig");

const Lamp = struct {
    name: []const u8,
    kind: enum { oil, electric },
    range: f64,
    lit: bool,
    note: ?[]const u8 = null,
};

pub fn index(request: *jetzig.Request) !jetzig.View {
    const query = try request.queryParams();
    var root = try request.data(.object);
    try root.put("page", query.getT(.integer, "page") orelse 1);
    var lamps = try root.put("lamps", .array);
    try lamps.append(Lamp{ .name = "North", .kind = .oil, .range = 12.5, .lit = true });
    return request.render(.ok);
}

pub fn get(id: []const u8, request: *jetzig.Request) !jetzig.View {
    if (std.mem.eql(u8, id, "0")) return request.fail(.not_found);
    var root = try request.data(.object);
    try root.put("id", id);
    try root.put("lamp", Lamp{ .name = "North", .kind = .oil, .range = 12.5, .lit = true });
    return request.render(.ok);
}

pub fn new(request: *jetzig.Request) !jetzig.View {
    var root = try request.data(.object);
    try root.put("form", "new");
    return request.render(.ok);
}

pub fn edit(id: []const u8, request: *jetzig.Request) !jetzig.View {
    var root = try request.data(.object);
    try root.put("form", id);
    return request.render(.ok);
}

pub fn post(request: *jetzig.Request) !jetzig.View {
    const lamp = try request.expectParams(Lamp) orelse return request.fail(.unprocessable_entity);
    var root = try request.data(.object);
    try root.put("lamp", lamp);
    return request.render(.created);
}

pub fn put(id: []const u8, request: *jetzig.Request) !jetzig.View {
    const lamp = try request.expectParams(Lamp) orelse return request.fail(.unprocessable_entity);
    var root = try request.data(.object);
    try root.put("id", id);
    try root.put("lamp", lamp);
    return request.render(.ok);
}

pub fn patch(id: []const u8, request: *jetzig.Request) !jetzig.View {
    const Change = struct { lit: bool };
    const change = try request.expectParams(Change) orelse return request.fail(.unprocessable_entity);
    var root = try request.data(.object);
    try root.put("id", id);
    try root.put("lit", change.lit);
    return request.render(.ok);
}

pub fn delete(id: []const u8, request: *jetzig.Request) !jetzig.View {
    _ = id;
    return request.render(.no_content);
}
