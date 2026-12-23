const std = @import("std");
const zap = @import("zap");
const Crates = @import("Crates.zig");
const Rota = @import("Rota.zig");
const pages = @import("pages.zig");

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    const env = init.environ_map;
    const port = try std.fmt.parseInt(u16, env.get("PORT") orelse "8080", 10);

    // Exact paths, for every method.
    var router = zap.Router.init(gpa, .{ .not_found = pages.notFound });
    defer router.deinit();
    var desk = pages.Desk{ .opens = 8 };
    try router.handle_func_unbound("/", pages.index);
    try router.handle_func_unbound("/old", pages.old);
    try router.handle_func("/desk/hours", &desk, &pages.Desk.hours);
    try router.handle_func_unbound("/search", pages.search);
    for ([_][]const u8{ "/sides/east", "/sides/west" }) |side| {
        try router.handle_func_unbound(side, pages.done);
    }
    try router.handle_func_unbound(env.get("APP_HOOK_PATH").?, pages.done);

    // Endpoints take everything below their path; the rest goes to the router.
    var listener = zap.Endpoint.Listener.init(gpa, .{
        .port = port,
        .interface = "127.0.0.1",
        .on_request = router.on_request_handler(),
        .public_folder = "public",
        .max_body_size = 64 * 1024,
    });
    defer listener.deinit();

    var crates = Crates.init(gpa, "/api/crates");
    try listener.register(&crates);

    const Login = zap.Auth.BearerSingle;
    var login = try Login.init(gpa, "letmein", null);
    defer login.deinit();
    var rota = Rota{};
    const Guarded = zap.Endpoint.Authenticating(Rota, Login);
    var guarded = Guarded.init(&rota, &login);
    try listener.register(&guarded);

    try listener.listen();
    zap.start(.{ .threads = 2, .workers = 1 });
}
