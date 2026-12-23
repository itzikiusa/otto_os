const jetzig = @import("jetzig");

pub fn index(request: *jetzig.Request) !jetzig.View {
    return request.redirect("/lamps", .moved_permanently);
}
