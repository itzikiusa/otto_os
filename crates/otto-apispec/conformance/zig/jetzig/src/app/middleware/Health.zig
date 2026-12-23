const jetzig = @import("jetzig");

/// Answered before any view is looked up.
pub const routes = .{
    jetzig.middleware.route(.GET, "/health", .{ .content = "well", .content_type = "text/plain" }),
};
