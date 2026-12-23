const jetzig = @import("jetzig");

pub fn post(request: *jetzig.Request) !jetzig.View {
    const params = try request.params();
    const caption = params.getT(.string, "caption") orelse return request.fail(.bad_request);
    const photo = try request.file("photo") orelse return request.fail(.bad_request);
    if (caption.len == 0 or photo.content.len == 0) return request.fail(.unprocessable_entity);
    return request.redirect("/lamps", .found);
}
