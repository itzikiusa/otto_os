const std = @import("std");
const httpz = @import("httpz");
const mills = @import("mills.zig");
const staff = @import("staff.zig");
const App = @import("App.zig");

pub fn main(init: std.process.Init) !void {
    const port = try std.fmt.parseInt(u16, init.environ_map.get("PORT") orelse "8080", 10);

    var app = App{};
    var server = try httpz.Server(*App).init(init.io, init.gpa, .{
        .address = .localhost(port),
        .request = .{ .max_form_count = 10, .max_multiform_count = 10 },
    }, &app);
    defer server.deinit();
    defer server.stop();

    var router = try server.router(.{});
    router.get("/", index, .{});
    router.all("/any", done, .{});
    try router.tryGet("/tried", done, .{});
    router.head("/probe", done, .{});
    router.options("/probe", done, .{});
    router.method("PURGE", "/cache", done, .{});

    // Routes below one prefix.
    var api = router.group("/api/v1", .{});
    api.get("/mills", mills.list, .{});
    api.post("/mills", mills.create, .{});
    api.get("/mills/:id", mills.show, .{});
    api.put("/mills/:id", mills.replace, .{});
    api.delete("/mills/:id", mills.remove, .{});
    api.patch("/mills/:id/name", mills.rename, .{});
    api.get("/rows/:row/mills/:spot", mills.spot, .{});

    // A group behind the login of another dispatcher.
    var guarded = router.group("/staff", .{ .dispatcher = App.loggedIn });
    guarded.get("/rota", staff.rota, .{});
    guarded.delete("/people/:name", staff.dismiss, .{});
    router.get("/safe", staff.coins, .{ .dispatcher = App.loggedIn });

    router.get("/rooms/*/key", done, .{});
    router.get("/files/*", done, .{});
    router.post("/forms", form, .{});
    router.post("/photos", photo, .{});
    router.get("/live", App.live, .{});

    inline for (.{ "east", "west" }) |side| {
        router.get("/sides/" ++ side, done, .{});
    }
    router.post(init.environ_map.get("APP_HOOK_PATH").?, done, .{});

    try server.listen();
}

fn index(_: *App, _: *httpz.Request, res: *httpz.Response) !void {
    res.body = "windmills";
}

fn done(_: *App, _: *httpz.Request, res: *httpz.Response) !void {
    res.status = 204;
}

fn form(_: *App, req: *httpz.Request, res: *httpz.Response) !void {
    const fields = try req.formData();
    const name = fields.get("name") orelse {
        res.status = 400;
        return res.json(.{ .message = "name is missing" }, .{});
    };
    try res.json(.{ .name = name }, .{});
}

fn photo(_: *App, req: *httpz.Request, res: *httpz.Response) !void {
    const fields = try req.multiFormData();
    const file = fields.get("photo") orelse {
        res.status = 400;
        return res.json(.{ .message = "photo is missing" }, .{});
    };
    try res.json(.{ .size = file.value.len, .caption = if (fields.get("caption")) |c| c.value else "" }, .{});
}
