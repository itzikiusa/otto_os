const std = @import("std");
const zap = @import("zap");

pub fn index(r: zap.Request) !void {
    try r.setContentType(.TEXT);
    try r.sendBody("saltworks");
}

pub fn old(r: zap.Request) !void {
    try r.redirectTo("/", .moved_permanently);
}

pub fn done(r: zap.Request) !void {
    r.setStatus(.no_content);
    r.markAsFinished(true);
}

pub fn search(r: zap.Request) !void {
    r.parseQuery();
    const term = r.getParamSlice("q") orelse "everything";
    var buf: [256]u8 = undefined;
    try r.sendJson(try zap.util.stringifyBuf(&buf, .{ .term = term, .hits = 3 }, .{}));
}

pub fn notFound(r: zap.Request) !void {
    r.setStatus(.not_found);
    try r.sendJson("{\"message\":\"nothing here\"}");
}

pub const Desk = struct {
    opens: u8,

    pub fn hours(self: *Desk, r: zap.Request) !void {
        var buf: [64]u8 = undefined;
        try r.sendJson(try zap.util.stringifyBuf(&buf, .{ .opens = self.opens }, .{}));
    }
};
