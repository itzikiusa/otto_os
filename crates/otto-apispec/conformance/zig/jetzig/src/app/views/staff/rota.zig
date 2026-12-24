const jetzig = @import("jetzig");

pub const actions = .{
    .before = .{@import("../../lib/StaffOnly.zig")},
};

pub fn index(request: *jetzig.Request) !jetzig.View {
    var root = try request.data(.object);
    try root.put("keeper", "Bo");
    try root.put("hours", 8);
    return request.render(.ok);
}

pub fn delete(id: []const u8, request: *jetzig.Request) !jetzig.View {
    _ = id;
    return request.render(.no_content);
}
