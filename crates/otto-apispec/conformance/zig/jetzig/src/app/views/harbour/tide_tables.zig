const jetzig = @import("jetzig");

pub const formats: jetzig.Route.Formats = .{ .index = &.{.json} };

pub fn index(request: *jetzig.Request) !jetzig.View {
    var root = try request.data(.array);
    try root.append(1.5);
    return request.render(.ok);
}

pub fn get(id: []const u8, request: *jetzig.Request) !jetzig.View {
    var root = try request.data(.object);
    try root.put("day", id);
    return request.render(.ok);
}
