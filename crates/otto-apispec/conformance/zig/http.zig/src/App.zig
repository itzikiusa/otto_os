const std = @import("std");
const httpz = @import("httpz");
const websocket = httpz.websocket;

const App = @This();

/// Runs in front of the routes that ask for it.
pub fn loggedIn(self: *App, action: httpz.Action(*App), req: *httpz.Request, res: *httpz.Response) !void {
    const given = req.header("authorization") orelse "";
    if (!std.mem.eql(u8, given, "Bearer letmein")) {
        res.status = 401;
        return res.json(.{ .message = "please log in" }, .{});
    }
    return action(self, req, res);
}

pub const WebsocketHandler = struct {
    conn: *websocket.Conn,

    pub fn init(conn: *websocket.Conn, _: void) !WebsocketHandler {
        return .{ .conn = conn };
    }

    pub fn clientMessage(self: *WebsocketHandler, data: []const u8) !void {
        return self.conn.write(data);
    }
};

pub fn live(_: *App, req: *httpz.Request, res: *httpz.Response) !void {
    if (try httpz.upgradeWebsocket(WebsocketHandler, req, res, {}) == false) {
        res.status = 400;
        res.body = "not a websocket";
    }
}
