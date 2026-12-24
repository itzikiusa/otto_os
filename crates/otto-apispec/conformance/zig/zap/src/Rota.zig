const zap = @import("zap");

const Rota = @This();

path: []const u8 = "/staff/rota",
error_strategy: zap.Endpoint.ErrorStrategy = .log_to_console,

pub fn get(_: *Rota, r: zap.Request) !void {
    try r.sendJson("[{\"driver\":\"Bo\",\"hours\":8}]");
}

pub fn delete(_: *Rota, r: zap.Request) !void {
    r.setStatus(.no_content);
    r.markAsFinished(true);
}

pub fn unauthorized(_: *Rota, r: zap.Request) !void {
    r.setStatus(.unauthorized);
    try r.sendJson("{\"message\":\"please log in\"}");
}
