const jetzig = @import("jetzig");

/// Rendered while the program is built.
pub fn index(request: *jetzig.StaticRequest) !jetzig.View {
    var root = try request.data(.object);
    try root.put("built", 1853);
    return request.render(.ok);
}
