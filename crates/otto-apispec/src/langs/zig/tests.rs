//! One small invented program per framework.

use super::items::add_file;
use super::read_program;
use crate::langs::tokens::check::{answer, fields, mime, needs, op, params, routes, statuses};
use crate::langs::tokens::syn::Program;
use crate::langs::Found;
use crate::model::{Auth, Op, Request, Scheme};

fn read(files: &[(&str, &str)]) -> Found {
    let mut p = Program::default();
    for (rel, text) in files.iter().filter(|f| f.0.ends_with(".zig")) {
        add_file(&mut p, rel, text);
    }
    let pages: Vec<&str> = files
        .iter()
        .map(|f| f.0)
        .filter(|rel| rel.ends_with(".zmpl"))
        .collect();
    read_program(&p, &pages)
}

#[test]
fn http_zig_across_files() {
    let found = read(&[
        (
            "src/main.zig",
            r#"
const std = @import("std");
const httpz = @import("httpz");
const users = @import("api/users.zig");
const RequireToken = @import("token.zig");

const App = struct { db: u32 };

pub fn main() !void {
    var gpa = std.heap.GeneralPurposeAllocator(.{}){};
    const allocator = gpa.allocator();
    var app = App{ .db = 1 };
    var server = try httpz.Server(*App).init(allocator, .{ .port = 5882 }, &app);
    defer server.deinit();
    const token = try server.middleware(RequireToken, .{ .secret = "x" });
    var router = try server.router(.{});
    router.get("/", index, .{});
    router.method("PURGE", "/cache", index, .{});
    try router.tryAll("/any", index, .{});
    var api = router.group("/api", .{ .middlewares = &.{token} });
    users.register(&api);
    try server.listen();
}
fn index(_: *App, _: *httpz.Request, res: *httpz.Response) !void {
    res.content_type = .HTML;
    res.body = "<h1>Hello</h1>";
}
"#,
        ),
        (
            "src/token.zig",
            r#"
const httpz = @import("httpz");
secret: []const u8,
pub const Self = @This();
pub const Config = struct { secret: []const u8 };
pub fn init(config: Config) !Self { return .{ .secret = config.secret }; }
pub fn execute(self: *const Self, req: *httpz.Request, res: *httpz.Response, executor: anytype) !void {
    const header = req.header("authorization") orelse {
        res.status = 401;
        return;
    };
    if (!std.mem.startsWith(u8, header, "Bearer ")) return;
    return executor.next();
}
"#,
        ),
        (
            "src/api/users.zig",
            r#"
const std = @import("std");
const httpz = @import("httpz");
const User = struct { id: u32, name: []const u8, mail: ?[]const u8 = null };

pub fn register(group: anytype) void {
    group.get("/users/:id", show, .{});
    group.post("/users", create, .{});
    var inner = group.group("/more", .{});
    inner.get("/list", list, .{ .middleware_strategy = .replace });
}
/// One user.
fn show(_: *App, req: *httpz.Request, res: *httpz.Response) !void {
    const id = std.fmt.parseInt(u32, req.param("id").?, 10) catch {
        res.status = 400;
        return;
    };
    const user = User{ .id = id, .name = "x" };
    try res.json(user, .{});
}
fn create(_: *App, req: *httpz.Request, res: *httpz.Response) !void {
    const input = try req.json(struct { name: []const u8, age: ?u8 }) orelse return;
    res.status = 201;
    try res.json(.{ .ok = true, .name = input.name }, .{});
}
fn list(_: *App, req: *httpz.Request, res: *httpz.Response) !void {
    const query = try req.query();
    const page = query.get("page") orelse "1";
    try res.json(.{ .page = page }, .{});
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "ANY /any",
            "GET /",
            "GET /api/more/list",
            "GET /api/users/{id}",
            "POST /api/users",
            "PURGE /cache",
        ]
    );
    let index = op(&found, "GET", "/");
    assert_eq!(index.replies[0].mime.as_deref(), Some("text/html"));
    assert!(matches!(index.auth, Auth::None));
    let show = op(&found, "GET", "/api/users/{id}");
    assert_eq!(show.params[0].schema["type"], "integer");
    assert_eq!(statuses(show), [200, 400]);
    assert_eq!(answer(&found, show, 200), ["id", "mail", "name"]);
    assert_eq!(show.summary.as_deref(), Some("One user"));
    assert!(needs(show, &Scheme::Bearer));
    let create = op(&found, "POST", "/api/users");
    assert_eq!(fields(&found, create), ["age", "name"]);
    assert_eq!(statuses(create), [201]);
    let list = op(&found, "GET", "/api/more/list");
    assert_eq!(params(list), ["query:page?"]);
    assert!(matches!(list.auth, Auth::None));
}

#[test]
fn zap_endpoints_and_router() {
    let found = read(&[
        (
            "src/main.zig",
            r#"
const std = @import("std");
const zap = @import("zap");
const Users = @import("users.zig");

const Pages = struct {
    pub fn hello(_: *Pages, r: zap.Request) !void {
        r.setContentType(.HTML) catch return;
        r.sendBody("<b>hi</b>") catch return;
    }
};
fn on_request(r: zap.Request) !void {
    if (r.path) |p| { if (std.mem.eql(u8, p, "/secret")) return; }
}
pub fn main() !void {
    var router = zap.Router.init(allocator, .{ .not_found = on_request });
    var pages = Pages{};
    try router.handle_func("/hello", &pages, &Pages.hello);

    var listener = zap.Endpoint.Listener.init(allocator, .{ .port = 3000, .on_request = on_request, .public_folder = "public" });
    var users = Users.init(allocator, "/users");
    const Auth = zap.Auth.BearerSingle;
    var auth = try Auth.init(allocator, "token", null);
    const Guarded = zap.Endpoint.Authenticating(Users, Auth);
    var guarded = Guarded.init(&users, &auth);
    try listener.register(&guarded);
}
"#,
        ),
        (
            "src/users.zig",
            r#"
const std = @import("std");
const zap = @import("zap");
pub const Self = @This();
path: []const u8,
error_strategy: zap.Endpoint.ErrorStrategy = .log_to_response,
const Input = struct { name: []const u8 };

pub fn init(a: std.mem.Allocator, path: []const u8) Self {
    return .{ .path = path };
}
pub fn get(self: *Self, r: zap.Request) !void {
    r.parseQuery();
    const q = r.getParamSlice("q");
    try r.sendJson("{\"users\": []}");
}
pub fn post(self: *Self, r: zap.Request) !void {
    if (r.body) |body| {
        const parsed = try std.json.parseFromSlice(Input, self.alloc, body, .{});
        defer parsed.deinit();
        r.setStatus(.created);
        try r.sendJson(try std.json.stringifyAlloc(self.alloc, parsed.value, .{}));
    }
}
pub fn unauthorized(_: *Self, r: zap.Request) !void {
    r.setStatus(.unauthorized);
    try r.sendBody("no");
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        ["ANY /hello", "GET /*", "GET /users", "POST /users"]
    );
    let get = op(&found, "GET", "/users");
    assert_eq!(params(get), ["query:q?"]);
    assert_eq!(answer(&found, get, 200), ["users"]);
    assert_eq!(statuses(get), [200, 401]);
    assert!(needs(get, &Scheme::Bearer));
    let post = op(&found, "POST", "/users");
    assert_eq!(fields(&found, post), ["name"]);
    assert_eq!(answer(&found, post, 201), ["name"]);
    assert_eq!(found.needs_look.len(), 1);
}

#[test]
fn jetzig_views_and_routes() {
    let found = read(&[
        (
            "src/main.zig",
            r#"
const jetzig = @import("jetzig");
pub fn init(app: *jetzig.App) !void {
    app.route(.GET, "/custom/:name/all", @import("app/views/custom/foo.zig"), .bar);
}
"#,
        ),
        (
            "src/app/views/custom/foo.zig",
            r#"
const jetzig = @import("jetzig");
pub fn bar(id: []const u8, request: *jetzig.Request) !jetzig.View {
    return request.renderText("x", .created);
}
"#,
        ),
        (
            "src/app/views/shop/items.zig",
            r#"
const jetzig = @import("jetzig");
pub fn index(request: *jetzig.Request) !jetzig.View {
    const params = try request.params();
    const page = params.get("page");
    var root = try request.data(.object);
    try root.put("total", 3);
    return request.render(.ok);
}
pub fn get(id: []const u8, request: *jetzig.Request) !jetzig.View { return request.render(.ok); }
pub fn post(request: *jetzig.Request) !jetzig.View {
    const Params = struct { title: []const u8 };
    const params = try request.expectParams(Params) orelse return request.fail(.unprocessable_entity);
    return request.redirect("/shop/items", .found);
}
fn helper() void {}
"#,
        ),
        ("src/app/views/shop/items/index.zmpl", ""),
        (
            "src/app/views/root.zig",
            r#"
const jetzig = @import("jetzig");
pub fn index(request: *jetzig.Request, data: *jetzig.Data) !jetzig.View { return request.render(.ok); }
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "GET /",
            "GET /custom/{name}/all",
            "GET /shop/items",
            "GET /shop/items/{id}",
            "POST /shop/items",
        ]
    );
    let index = op(&found, "GET", "/shop/items");
    assert_eq!(params(index), ["query:page?"]);
    assert_eq!(index.replies.len(), 2);
    let post = op(&found, "POST", "/shop/items");
    assert_eq!(fields(&found, post), ["title"]);
    assert_eq!(statuses(post), [302, 422]);
    assert_eq!(statuses(op(&found, "GET", "/custom/{name}/all")), [201]);
}

#[test]
fn http_zig_types_handed_over_and_files() {
    let found = read(&[(
        "src/main.zig",
        r#"
const std = @import("std");
const httpz = @import("httpz");
const Pot = struct { id: u32, glaze: ?[]const u8 = null };
pub fn main() !void {
    var server = try httpz.Server(void).init(allocator, .{ .port = 1 }, {});
    var router = try server.router(.{});
    router.post("/pots", create, .{});
    router.put("/pots", rename, .{});
    router.post("/shards", shard, .{});
}
fn read(comptime T: type, req: *httpz.Request, res: *httpz.Response) !?T {
    if (req.json(T) catch null) |value| return value;
    res.status = 400;
    try res.json(.{ .why = "bad" }, .{});
    return null;
}
fn create(req: *httpz.Request, res: *httpz.Response) !void {
    const pot = (try read(Pot, req, res)) orelse return;
    res.status = 201;
    try res.json(pot, .{});
}
fn rename(req: *httpz.Request, res: *httpz.Response) !void {
    const form = try req.formData();
    const glaze = form.get("glaze") orelse {
        res.status = 400;
        return;
    };
    try res.json(.{ .glaze = glaze }, .{});
}
fn shard(req: *httpz.Request, res: *httpz.Response) !void {
    const form = try req.multiFormData();
    const scan = form.get("scan") orelse return;
    const words = form.get("words") orelse return;
    try res.json(.{ .size = scan.value.len, .words = words.value }, .{});
}
"#,
    )]);
    let create = op(&found, "POST", "/pots");
    assert_eq!(fields(&found, create), ["glaze", "id"]);
    assert_eq!(answer(&found, create, 201), ["glaze", "id"]);
    assert_eq!(statuses(create), [201, 400]);
    let pot = &found.components.schemas["Pot"];
    assert_eq!(pot["properties"]["glaze"]["nullable"], true);
    let of = |x: &Op, status: i64| {
        x.replies
            .iter()
            .find(|r| r.status == Some(status))
            .unwrap()
            .schema
            .clone()
            .unwrap()
    };
    assert_eq!(
        of(op(&found, "PUT", "/pots"), 200)["properties"]["glaze"]["type"],
        "string"
    );
    let shard = op(&found, "POST", "/shards");
    assert_eq!(of(shard, 200)["properties"]["size"]["type"], "integer");
    let Request::Bodies { bodies, .. } = &shard.request else {
        panic!("no form");
    };
    assert_eq!(bodies[0].schema["properties"]["scan"]["format"], "binary");
    assert!(bodies[0].schema["properties"]["words"]
        .get("format")
        .is_none());
}

#[test]
fn jetzig_middleware_checks_and_lists() {
    let found = read(&[
        (
            "src/main.zig",
            r#"
const jetzig = @import("jetzig");
pub const jetzig_options = struct {
    pub const middleware: []const type = &.{@import("app/middleware/Up.zig")};
};
"#,
        ),
        (
            "src/app/middleware/Up.zig",
            r#"
const jetzig = @import("jetzig");
pub const routes = .{
    jetzig.middleware.route(.GET, "/up", .{ .content = "yes", .content_type = "text/plain" }),
};
"#,
        ),
        (
            "src/app/lib/Keeper.zig",
            r#"
const std = @import("std");
const jetzig = @import("jetzig");
pub fn beforeRender(request: *jetzig.Request, route: jetzig.views.Route) !void {
    const given = request.getHeader("authorization") orelse "";
    if (!std.mem.startsWith(u8, given, "Bearer ")) _ = request.fail(.unauthorized);
}
"#,
        ),
        (
            "src/app/views/vault/coins.zig",
            r#"
const jetzig = @import("jetzig");
const Coin = struct { year: u16 };
pub const actions = .{ .before = .{@import("../../lib/Keeper.zig")} };
pub fn index(request: *jetzig.Request) !jetzig.View {
    const query = try request.queryParams();
    var root = try request.data(.object);
    try root.put("from", query.getT(.integer, "from") orelse 0);
    var coins = try root.put("coins", .array);
    try coins.append(Coin{ .year = 1911 });
    return request.render(.ok);
}
pub fn post(request: *jetzig.Request) !jetzig.View {
    const params = try request.params();
    const note = params.getT(.string, "note") orelse return request.fail(.bad_request);
    const picture = try request.file("picture") orelse return request.fail(.bad_request);
    return request.redirect("/vault/coins", .found);
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        ["GET /up", "GET /vault/coins", "POST /vault/coins"]
    );
    let up = op(&found, "GET", "/up");
    assert_eq!(up.replies[0].mime.as_deref(), Some("text/plain"));
    assert!(matches!(up.auth, Auth::None));
    let list = op(&found, "GET", "/vault/coins");
    assert!(needs(list, &Scheme::Bearer));
    assert_eq!(statuses(list), [200, 401]);
    // There is no template, so there is no page.
    let good: Vec<_> = list
        .replies
        .iter()
        .filter(|r| r.status == Some(200))
        .collect();
    assert_eq!(good.len(), 1);
    let of = good[0].schema.as_ref().unwrap();
    assert_eq!(of["properties"]["from"]["type"], "integer");
    assert_eq!(of["properties"]["coins"]["type"], "array");
    let add = op(&found, "POST", "/vault/coins");
    assert_eq!(mime(add), "multipart/form-data");
    assert_eq!(fields(&found, add), ["note", "picture"]);
}

#[test]
fn tokamak_statuses_and_groups() {
    let found = read(&[
        (
            "src/main.zig",
            r#"
const tk = @import("tokamak");
const app = @import("app.zig");
pub fn main() !void {
    const routes = app.all(env);
    var server = try tk.Server.init(io, gpa, &routes, .{});
    try server.start();
}
"#,
        ),
        (
            "src/app.zig",
            r#"
const tk = @import("tokamak");
const Leaf = struct { id: u32 };
const leaves: []const tk.Route = &.{ .post("/leaves", add), .get("/leaves/:id", one) };
const late: []const tk.Route = &.{.get("/", one)};
pub fn all(env: anytype) [2]tk.Route {
    return .{
        .group(env.get("LATE").?, late),
        .group("/tree", leaves),
    };
}
fn add(res: *tk.Response, leaf: Leaf) Leaf {
    res.status = 201;
    return leaf;
}
fn one(id: u32) !Leaf {
    return if (id == 0) error.NotFound else Leaf{ .id = id };
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        ["GET /tree/leaves/{id}", "POST /tree/leaves"]
    );
    assert_eq!(statuses(op(&found, "POST", "/tree/leaves")), [201]);
    assert_eq!(statuses(op(&found, "GET", "/tree/leaves/{id}")), [200, 404]);
    assert_eq!(found.needs_look.len(), 1);
    assert_eq!(
        (found.needs_look[0].file.as_str(), found.needs_look[0].line),
        ("src/app.zig", 8)
    );
}

#[test]
fn tokamak() {
    let found = read(&[
        (
            "src/main.zig",
            r#"
const std = @import("std");
const tk = @import("tokamak");
const api = @import("api.zig");

const routes: []const tk.Route = &.{
    tk.logger(.{}, &.{
        .get("/", tk.send("Hello")),
        .get("/find?", find),
        .group("/api", &.{ auth(&.{ .router(api) }) }),
    }),
    .get("/assets/*", tk.static.dir("assets", .{})),
    .send(error.NotFound),
};
fn auth(children: []const tk.Route) tk.Route {
    const H = struct {
        fn handleAuth(ctx: *tk.Context) anyerror!void {
            const token = ctx.req.header("authorization") orelse return error.Unauthorized;
            if (!std.mem.startsWith(u8, token, "Bearer ")) return error.Unauthorized;
            return ctx.next();
        }
    };
    return .{ .handler = &H.handleAuth, .children = children };
}
const Find = struct { q: []const u8, limit: u32 = 10 };
fn find(db: *Db, query: Find) ![]const []const u8 { return db.find(query.q); }

pub fn main() !void {
    var server = try tk.Server.init(gpa.allocator(), routes, .{ .listen = .{ .port = 8080 } });
    try server.start();
}
"#,
        ),
        (
            "src/api.zig",
            r#"
const std = @import("std");
const Post = struct { id: u32, title: []const u8 };
pub fn @"GET /posts/:id"(db: *Db, id: u32) !Post {
    return db.get(id) orelse error.NotFound;
}
pub fn @"POST /posts"(db: *Db, data: Post) !void { try db.put(data); }
pub fn @"DELETE /posts/:id"(res: *tk.Response, id: u32) !void {
    if (id == 0) return error.NotFound;
    try res.json(.{ .gone = true }, .{});
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /api/posts/{id}",
            "GET /",
            "GET /api/posts/{id}",
            "GET /assets/*",
            "GET /find",
            "POST /api/posts",
        ]
    );
    let find = op(&found, "GET", "/find");
    assert_eq!(params(find), ["query:limit?", "query:q"]);
    let get = op(&found, "GET", "/api/posts/{id}");
    assert_eq!(get.params[0].schema["type"], "integer");
    assert_eq!(answer(&found, get, 200), ["id", "title"]);
    assert!(needs(get, &Scheme::Bearer));
    let add = op(&found, "POST", "/api/posts");
    assert_eq!(mime(add), "application/json");
    assert_eq!(fields(&found, add), ["id", "title"]);
    assert_eq!(statuses(add), [204]);
    let gone = op(&found, "DELETE", "/api/posts/{id}");
    assert_eq!(statuses(gone), [200, 404]);
}

#[test]
fn frameworks_nobody_listed_and_unknown_paths() {
    let found = read(&[
        (
            "src/tiny.zig",
            r#"
const tiny = @import("tiny");
pub fn main() !void { var app = tiny.App.init(); app.get("/things/:id", thing); }
fn thing() void {}
"#,
        ),
        (
            "src/main.zig",
            r#"
const httpz = @import("httpz");
fn setup(router: *httpz.Router(void, void), base: []const u8) void {
    router.get(base, index, .{});
}
fn index(_: *httpz.Request, res: *httpz.Response) !void { res.body = "x"; }
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /things/{id}"]);
    assert_eq!(found.ops[0].framework, "generic");
    assert_eq!(found.needs_look.len(), 1);
    assert_eq!(found.needs_look[0].line, 4);
}

#[test]
fn an_endpoint_of_zap_with_a_value_behind_its_path() {
    let found = read(&[(
        "src/main.zig",
        r#"
const std = @import("std");
const zap = @import("zap");
const Pens = struct {
    ep: zap.Endpoint = undefined,
    fn init(at: []const u8) Pens {
        return .{ .ep = zap.Endpoint.init(.{ .path = at, .get = get, .post = post, .delete = remove }) };
    }
    fn numberOf(self: *Pens, path: []const u8) ?usize {
        if (path.len >= self.ep.settings.path.len + 2) {
            const rest = path[self.ep.settings.path.len + 1 ..];
            return std.fmt.parseUnsigned(usize, rest, 10) catch null;
        }
        return null;
    }
    fn get(e: *zap.Endpoint, r: zap.Request) void {
        const self = @fieldParentPtr(Pens, "ep", e);
        if (r.path) |path| {
            if (path.len == e.settings.path.len) return r.sendJson("[]") catch return;
            if (self.numberOf(path)) |number| r.sendJson("{}") catch return;
        }
    }
    fn post(_: *zap.Endpoint, r: zap.Request) void { r.setStatusNumeric(201); }
    fn remove(e: *zap.Endpoint, r: zap.Request) void {
        const self = @fieldParentPtr(Pens, "ep", e);
        if (self.numberOf(r.path.?)) |number| r.setStatusNumeric(204);
    }
};
pub fn main() !void {
    var listener = zap.Endpoint.Listener.init(std.heap.page_allocator, .{ .port = 1, .on_request = null });
    var pens = Pens.init("/pens");
    try listener.register(&pens.ep);
    try listener.listen();
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /pens/{number}",
            "GET /pens",
            "GET /pens/{number}",
            "POST /pens"
        ]
    );
}

#[test]
fn routes_of_tokamak_in_variables() {
    let found = read(&[
        (
            "src/main.zig",
            r#"
const tk = @import("tokamak");
const pens = @import("pens.zig");
const routes: []const tk.Route = &.{
    tk.logger(.{}, &.{.group("/api", &.{pens.all})}),
    .get("/up", up),
};
fn up() []const u8 { return "ok"; }
"#,
        ),
        (
            "src/pens.zig",
            r#"
const tk = @import("tokamak");
pub const all = tk.Route.group("/pens", &.{ .get("/", list), .delete("/:id", drop) });
fn list() []const u8 { return "a"; }
fn drop(id: u32) void { _ = id; }
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        ["DELETE /api/pens/{id}", "GET /api/pens", "GET /up"]
    );
}
