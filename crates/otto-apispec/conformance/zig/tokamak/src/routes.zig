const std = @import("std");
const tk = @import("tokamak");
const looms = @import("looms.zig");

const routes: []const tk.Route = &.{
    .get("/", index),
    .get("/search?", search),
    .group("/api/v1", &.{
        .router(looms),
        .get("/rows/:row/looms/:spot", spot),
    }),
    .group("/staff", &.{
        login(&.{
            .get("/rota", rota),
            .delete("/people/:name", dismiss),
        }),
    }),
    .post0("/looms/:id/start", start),
    .put0("/lamps/:id", start),
    .patch0("/lamps/:id", start),
    .get("/notes/*", notes),
    .get("/old", tk.redirect("/")),
    .get("/tea", tk.send(@as([]const u8, "tea"))),
    .get("/assets/*", tk.static.dir("public", .{})),
    .get("/logo", tk.static.file("public/logo.txt")),
    .get("/openapi.json", tk.swagger.json(.{ .info = .{ .title = "Weaving" } })),
};

const hook: []const tk.Route = &.{.post0("/", done)};

/// The fixed routes and one whose path comes from the environment.
pub fn all(env: anytype) [2]tk.Route {
    return .{
        .group(env.get("APP_HOOK_PATH").?, hook),
        tk.logger(.{}, routes),
    };
}

/// Lets only requests with the right token through to the routes below it.
fn login(children: []const tk.Route) tk.Route {
    return .{ .handler = &checkLogin, .children = children };
}

fn checkLogin(ctx: *tk.Context) anyerror!void {
    const given = ctx.req.header("authorization") orelse "";
    if (!std.mem.eql(u8, given, "Bearer letmein")) return ctx.send(error.Unauthorized);
    try ctx.next();
}

const Search = struct { q: []const u8, page: u32 = 1 };
const Found = struct { q: []const u8, page: u32, hits: u32 };

fn search(query: Search) Found {
    return .{ .q = query.q, .page = query.page, .hits = 2 };
}

const Spot = struct { row: u32, spot: []const u8 };

fn spot(row: u32, place: []const u8) Spot {
    return .{ .row = row, .spot = place };
}

const Shift = struct { weaver: []const u8, hours: u8 };

fn rota() []const Shift {
    return &.{.{ .weaver = "Bo", .hours = 8 }};
}

fn dismiss(_: []const u8) void {}

fn start(_: u32) void {}

fn done() void {}

fn index() []const u8 {
    return "weaving";
}

fn notes(req: *tk.Request) []const u8 {
    return req.url.path;
}
