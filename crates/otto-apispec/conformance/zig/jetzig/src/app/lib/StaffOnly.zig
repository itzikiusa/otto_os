const std = @import("std");
const jetzig = @import("jetzig");

/// Refuses requests without the right token.
pub fn beforeRender(request: *jetzig.Request, route: jetzig.views.Route) !void {
    _ = route;
    const given = request.getHeader("authorization") orelse "";
    if (!std.mem.eql(u8, given, "Bearer letmein")) _ = request.fail(.unauthorized);
}
