const jetzig = @import("jetzig");

pub fn lamps(id: []const u8, request: *jetzig.Request) !jetzig.View {
    var root = try request.data(.object);
    try root.put("keeper", id);
    return request.render(.ok);
}

pub fn leave(id: []const u8, request: *jetzig.Request) !jetzig.View {
    _ = id;
    return request.render(.accepted);
}

pub fn logs(args: []const []const u8, request: *jetzig.Request) !jetzig.View {
    var root = try request.data(.object);
    try root.put("parts", args.len);
    return request.render(.ok);
}

pub fn silence(request: *jetzig.Request) !jetzig.View {
    return request.render(.no_content);
}
