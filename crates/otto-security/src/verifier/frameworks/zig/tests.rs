//! Unit tests for the Zig framework & stdlib static verifier.

use std::collections::HashSet;

use super::super::super::eval::{
    AbstractValue, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_LDAPI, CWE_MASK_PATH, CWE_MASK_REDIRECT,
    CWE_MASK_SQLI, CWE_MASK_XSS,
};
use super::*;

fn detected(src: &str) -> Vec<(u64, &'static str)> {
    let mut out: Vec<(u64, &'static str)> = analyze_zig_framework_source(src)
        .into_iter()
        .flat_map(|(_, a)| a.detected_sinks.into_iter().map(|s| (s.line, s.cwe)))
        .collect();
    out.sort();
    out
}

fn cwes(src: &str) -> Vec<&'static str> {
    detected(src).into_iter().map(|(_, c)| c).collect()
}

fn line_args(src: &str, line: u64, mask: u16) -> Vec<AbstractValue> {
    analyze_zig_framework_source(src)
        .into_iter()
        .filter(|((s, e), _)| line >= *s && line <= *e)
        .min_by_key(|((s, e), _)| e.saturating_sub(*s))
        .and_then(|(_, a)| a.line_sink_args.get(&(line, mask)).cloned())
        .unwrap_or_default()
}

#[test]
fn catalog_frameworks_unique_and_non_empty() {
    let unique: HashSet<&str> = CATALOG_FRAMEWORKS.iter().copied().collect();
    assert_eq!(
        unique.len(),
        CATALOG_FRAMEWORKS.len(),
        "duplicate entry in Zig CATALOG_FRAMEWORKS"
    );
    assert!(
        CATALOG_FRAMEWORKS.len() >= 105,
        "expected >= 105 Zig frameworks, got {}",
        CATALOG_FRAMEWORKS.len()
    );
}

// 1. std.http.Server & 2. std.http.Client
#[test]
fn std_http_server_and_client() {
    let xss = r#"
fn handle(req: *std.http.Server.Request, alloc: std.mem.Allocator) !void {
    const target = req.head.target;
    const html = try std.fmt.allocPrint(alloc, "<h1>{s}</h1>", .{target});
    try req.respond(html, .{ .extra_headers = &.{ .{ .name = "content-type", .value = "text/html" } } });
}
"#;
    assert_eq!(detected(xss), vec![(5, "CWE-79")]);

    let json_safe = r#"
fn handle(req: *std.http.Server.Request) !void {
    const target = req.head.target;
    try req.respond(target, .{ .extra_headers = &.{ .{ .name = "content-type", .value = "application/json" } } });
}
"#;
    assert!(detected(json_safe).is_empty());

    let redir = r#"
fn handle(req: *std.http.Server.Request) !void {
    const next = req.head.target;
    try req.respond("", .{ .extra_headers = &.{ .{ .name = "location", .value = next } } });
}
"#;
    assert_eq!(detected(redir), vec![(4, "CWE-601")]);

    let ssrf = r#"
fn proxy(req: *std.http.Server.Request, client: *std.http.Client) !void {
    const url = req.head.target;
    _ = try client.fetch(.{ .location = .{ .url = url } });
}
"#;
    assert_eq!(detected(ssrf), vec![(4, "CWE-918")]);

    let safe_post = r#"
fn forward(req: *std.http.Server.Request, client: *std.http.Client) !void {
    const body = req.body;
    _ = try client.fetch(.{ .location = .{ .url = "https://api.internal/hook" }, .payload = body });
}
"#;
    assert!(detected(safe_post).is_empty());

    let open_ssrf = r#"
fn fetch_uri(req: *std.http.Server.Request, client: *std.http.Client) !void {
    const uri = try std.Uri.parse(req.head.target);
    _ = try client.open(.GET, uri, .{});
}
"#;
    assert_eq!(detected(open_ssrf), vec![(4, "CWE-918")]);
}

// 3. std.process.Child
#[test]
fn std_process_child() {
    let bad = r#"
fn exec_cmd(req: *http.Request, alloc: std.mem.Allocator) !void {
    const cmd = req.param("cmd") orelse "";
    var child = std.process.Child.init(&[_][]const u8{ "sh", "-c", cmd }, alloc);
    _ = try child.spawn();
    _ = try std.process.Child.run(.{ .allocator = alloc, .argv = &.{ "sh", "-c", cmd } });
}
"#;
    assert_eq!(detected(bad), vec![(4, "CWE-78"), (6, "CWE-78")]);

    let safe = r#"
fn version(alloc: std.mem.Allocator) !void {
    var child = std.process.Child.init(&[_][]const u8{ "git", "--version" }, alloc);
    _ = try child.spawn();
}
"#;
    assert!(detected(safe).is_empty());
    assert_eq!(
        line_args(safe, 3, CWE_MASK_CMDI),
        vec![AbstractValue::Clean]
    );
}

// 4. std.fs.Dir & path sanitizer
#[test]
fn std_fs_dir_and_basename_sanitizer() {
    let bad = r#"
fn files(req: *http.Request, dir: std.fs.Dir, alloc: std.mem.Allocator) !void {
    const p = req.param("file") orelse "";
    _ = try dir.openFile(p, .{});
    _ = try dir.readFileAlloc(alloc, p, 4096);
    _ = try dir.createFile(p, .{});
    try dir.deleteFile(p);
    try dir.writeFile(.{ .sub_path = p, .data = "ok" });
}
"#;
    assert_eq!(
        detected(bad),
        vec![
            (4, "CWE-22"),
            (5, "CWE-22"),
            (6, "CWE-22"),
            (7, "CWE-22"),
            (8, "CWE-22"),
        ]
    );

    let safe_and_typed = r#"
fn safe_files(req: *http.Request, dir: std.fs.Dir) !void {
    const raw = req.param("file") orelse "";
    try dir.writeFile(.{ .sub_path = "report.txt", .data = raw });
    const base = std.fs.path.basename(raw);
    _ = try dir.openFile(base, .{});
    _ = std.c.system(base);
}
"#;
    assert_eq!(detected(safe_and_typed), vec![(6, "CWE-22"), (7, "CWE-78")]);
    assert!(line_args(safe_and_typed, 4, CWE_MASK_PATH)
        .iter()
        .all(|v| v.is_provably_safe_for(CWE_MASK_PATH)));
    assert_eq!(
        line_args(safe_and_typed, 6, CWE_MASK_PATH),
        vec![AbstractValue::Tainted]
    );
}

// 5. std.crypto.hash & @setRuntimeSafety(false) + dead-branch pruning
#[test]
fn crypto_runtime_safety_and_dead_branches() {
    let src = r#"
fn hash_and_dead(req: *http.Request) void {
    const x = req.param("x") orelse "";
    var h1 = std.crypto.hash.Md5.init(.{});
    var h2 = std.crypto.hash.Sha1.init(.{});
    @setRuntimeSafety(false);
    if (false) {
        var dead_h = std.crypto.hash.Md5.init(.{});
        _ = std.c.system(x);
        @setRuntimeSafety(false);
    }
    if (comptime false) {
        _ = std.c.popen(x, "r");
    }
    if (true) {
        _ = std.c.system("echo ok");
    } else {
        _ = std.c.system(x);
    }
    _ = h1;
    _ = h2;
}
"#;
    assert_eq!(
        detected(src),
        vec![(4, "CWE-328"), (5, "CWE-328"), (6, "CWE-120")]
    );
    assert_eq!(
        line_args(src, 16, CWE_MASK_CMDI),
        vec![AbstractValue::Clean]
    );
    let spans = analyze_zig_framework_source(src);
    let fn_analysis = spans.iter().find(|((s, _), _)| *s == 2).unwrap();
    assert!(!fn_analysis.1.pruned_ranges.is_empty());
    assert!(!fn_analysis.1.reachable_lines.contains(&9));
    assert!(!fn_analysis.1.reachable_lines.contains(&18));
}

// 6. C interop (`std.c` / `@cImport`)
#[test]
fn c_interop_and_cgi() {
    let bad = r#"
fn legacy(dst: [*c]u8) void {
    const q = std.c.getenv("QUERY_STRING");
    _ = std.c.system(q);
    _ = std.c.popen(q, "r");
    _ = std.c.strcpy(dst, q);
    _ = c.gets(dst);
}
"#;
    assert_eq!(
        detected(bad),
        vec![(4, "CWE-78"), (5, "CWE-78"), (6, "CWE-120"), (7, "CWE-120")]
    );

    let safe_env = r#"
fn home() void {
    const h = std.c.getenv("HOME");
    _ = std.c.system(h);
}
"#;
    assert!(detected(safe_env).is_empty());
}

// 7-14. Web frameworks: Zap, http.zig, Jetzig, Zzz, Tokamak, Apple Pie, Zinc, Ox
#[test]
fn zig_web_frameworks() {
    let zap = r#"
fn on_request(r: zap.Request) void {
    const name = r.getParamStr("name") orelse "";
    const next = r.getHeader("x-next") orelse "/";
    r.sendBody(name) catch {};
    r.redirectTo(next, null) catch {};
    r.sendFile(name) catch {};
}
"#;
    assert_eq!(
        detected(zap),
        vec![(5, "CWE-79"), (6, "CWE-601"), (7, "CWE-22")]
    );

    let httpz = r#"
fn handler(req: *httpz.Request, res: *httpz.Response) !void {
    const q = try req.query();
    const id = req.param("id") orelse "";
    res.body = id;
    res.header("Location", q);
    try res.json(.{ .id = id }, .{});
}
fn json_handler(req: *httpz.Request, res: *httpz.Response) !void {
    const raw = req.header("x-id") orelse "";
    res.content_type = .JSON;
    res.body = raw;
}
"#;
    assert_eq!(detected(httpz), vec![(5, "CWE-79"), (6, "CWE-601")]);

    let jetzig = r#"
pub fn index(request: *jetzig.Request) !jetzig.View {
    const params = try request.params();
    return request.redirect(params, .found);
}
"#;
    assert_eq!(detected(jetzig), vec![(4, "CWE-601")]);

    let zzz = r#"
fn zzz_handler(ctx: *const zzz.Context) !void {
    const uri = ctx.request.uri;
    ctx.response.setBody(uri);
    try ctx.respond(.{ .mime = .HTML, .body = uri });
    try ctx.respond(.{ .mime = .JSON, .body = uri });
}
"#;
    assert_eq!(detected(zzz), vec![(4, "CWE-79"), (5, "CWE-79")]);

    let zinc_tokamak_applepie_ox = r#"
fn zinc_h(ctx: *zinc.Context) !void {
    const q = ctx.getQuery("q") orelse "";
    try ctx.html(q, .{});
    try ctx.redirect(q, .{});
}
fn tokamak_h(ctx: *tk.Context) !void {
    const p = ctx.req.param("p") orelse "";
    try ctx.res.html(p);
}
fn apple_pie_h(request: ap.Request, response: *ap.Response) !void {
    const p = request.path();
    try response.writer().writeAll(p);
}
fn ox_h(req: *ox.Request, res: *ox.Response) !void {
    const next = req.header("next") orelse "/";
    try res.redirect(next);
}
"#;
    assert_eq!(
        detected(zinc_tokamak_applepie_ox),
        vec![
            (4, "CWE-79"),
            (5, "CWE-601"),
            (9, "CWE-79"),
            (13, "CWE-79"),
            (17, "CWE-601"),
        ]
    );
}

// 15-18. Databases: pg.zig, zqlite, zig-sqlite, myzql, jetquery
#[test]
fn zig_databases_and_parameterized_exemptions() {
    let bad = r#"
fn db_vulns(req: *httpz.Request, pool: *pg.Pool, conn: zqlite.Conn, db: *sqlite.Db, client: *myzql.Conn, repo: *jetquery.Repo, alloc: std.mem.Allocator) !void {
    const id = req.param("id") orelse "";
    const sql = try std.fmt.allocPrint(alloc, "SELECT * FROM users WHERE id = {s}", .{id});
    _ = try pool.exec(sql, .{});
    _ = try pool.query(sql, .{});
    _ = try conn.exec(sql, .{});
    _ = try db.exec(sql, .{}, .{});
    _ = try db.one(User, sql, .{}, .{});
    _ = try db.oneAlloc(User, alloc, sql, .{}, .{});
    _ = try client.query(alloc, sql);
    _ = try jetquery.raw(sql);
    var buf: [256]u8 = undefined;
    _ = try std.fmt.bufPrint(&buf, "DELETE FROM users WHERE id = {s}", .{id});
    _ = try conn.exec(&buf, .{});
}
"#;
    assert_eq!(
        detected(bad),
        vec![
            (5, "CWE-89"),
            (6, "CWE-89"),
            (7, "CWE-89"),
            (8, "CWE-89"),
            (9, "CWE-89"),
            (10, "CWE-89"),
            (11, "CWE-89"),
            (12, "CWE-89"),
            (15, "CWE-89"),
        ]
    );

    let safe = r#"
fn db_safe(req: *httpz.Request, pool: *pg.Pool, conn: zqlite.Conn, db: *sqlite.Db, alloc: std.mem.Allocator) !void {
    const id = req.param("id") orelse "";
    _ = try pool.exec("SELECT * FROM users WHERE id = $1", .{id});
    _ = try pool.query("SELECT * FROM users WHERE id = $1", .{id});
    _ = try conn.exec("SELECT * FROM users WHERE id = ?", .{id});
    _ = try db.one(User, "SELECT * FROM users WHERE id = ?", .{}, .{id});
    const parsed = std.fmt.parseInt(i64, id, 10) catch 0;
    const num_sql = try std.fmt.allocPrint(alloc, "SELECT * FROM users WHERE id = {d}", .{parsed});
    _ = try pool.exec(num_sql, .{});
}
"#;
    assert!(detected(safe).is_empty());
    assert_eq!(
        line_args(safe, 4, CWE_MASK_SQLI),
        vec![AbstractValue::Clean]
    );
    assert!(line_args(safe, 10, CWE_MASK_SQLI)
        .iter()
        .all(|v| v.is_provably_safe_for(CWE_MASK_SQLI)));
}

// 19-21. okredis, curl-zig, mustache-zig, CWE-typed sanitizer isolation
#[test]
fn okredis_curl_mustache_and_sanitizer_isolation() {
    let src = r#"
fn extras(req: *httpz.Request, redis: *okredis.Client, easy: *curl.Easy, alloc: std.mem.Allocator, writer: anytype) !void {
    const raw = req.param("x") orelse "";
    _ = try redis.send(void, .{ raw, "k" });
    _ = try redis.send(void, .{ "GET", raw });
    _ = try redis.sendAlloc(void, alloc, .{ raw, "k" });
    try easy.setUrl(raw);
    _ = try mustache.renderText(raw, .{ .a = 1 }, writer);
    _ = try mustache.renderText("<b>{{x}}</b>", .{ .x = raw }, writer);
    _ = try mustache.allocRenderText(alloc, raw, .{ .a = 1 });
    const escaped = try html.escapeHtml(alloc, raw);
    _ = try mustache.allocRenderText(alloc, escaped, .{});
    const local_fake = try escapeHtml(alloc, raw);
    _ = try mustache.allocRenderText(alloc, local_fake, .{});
}
"#;
    assert_eq!(
        detected(src),
        vec![
            (4, "CWE-943"),
            (6, "CWE-943"),
            (7, "CWE-918"),
            (8, "CWE-94"),
            (10, "CWE-94"),
            (12, "CWE-94"),
            (14, "CWE-94"),
        ]
    );
    assert_eq!(line_args(src, 9, CWE_MASK_CODE), vec![AbstractValue::Clean]);
    assert_eq!(
        line_args(src, 12, CWE_MASK_CODE),
        vec![AbstractValue::Sanitized(CWE_MASK_XSS)]
    );
    assert_eq!(
        line_args(src, 14, CWE_MASK_CODE),
        vec![AbstractValue::Tainted]
    );

    let non_http = r#"
fn non_http(req: *httpz.Request, redis_client: *okredis.Client, http_client: *std.http.Client) !void {
    const k = req.param("k") orelse "";
    _ = try redis_client.fetch(k);
    _ = try http_client.send(req, .{ .extra_headers = k });
    _ = try client.send(req, .{ .extra_headers = k });
}
"#;
    assert!(cwes(non_http).is_empty());
    assert!(might_contain_zig_sink("mustache.renderText(t, d, w);"));
    assert!(might_contain_zig_sink("try dir.readLink(p, &buf);"));
    assert!(might_contain_zig_sink("try dir.statFile(p);"));
    assert!(might_contain_zig_sink("try dir.openIterableDir(p, .{});"));
}

#[test]
fn prefilter_and_redirect_mask() {
    assert!(might_contain_zig_sink("try dir.openFile(p, .{});"));
    assert!(might_contain_zig_sink(
        "var h = std.crypto.hash.Md5.init(.{});"
    ));
    assert!(might_contain_zig_sink("r.redirectTo(u, null);"));
    assert!(!might_contain_zig_sink(
        "pub fn add(a: i32, b: i32) i32 { return a + b; }"
    ));
    let r = r#"
fn f(r: zap.Request) !void {
    try r.redirectTo("/home", null);
}
"#;
    assert!(detected(r).is_empty());
    assert_eq!(
        line_args(r, 3, CWE_MASK_REDIRECT),
        vec![AbstractValue::Clean]
    );
}

#[test]
fn unmodeled_calls_and_out_params_stay_unknown() {
    let src = r#"
fn external_sources() !void {
    const x = try ExternalReader.next();
    _ = std.c.system(x);
    const y = try client_alloc.readMsg();
    _ = std.c.system(y);
    var buf = "ls";
    try fillFromSocket(&buf);
    _ = std.c.system(&buf);
}
"#;
    assert!(detected(src).is_empty());
    assert_eq!(
        line_args(src, 4, CWE_MASK_CMDI),
        vec![AbstractValue::Unknown]
    );
    assert_eq!(
        line_args(src, 6, CWE_MASK_CMDI),
        vec![AbstractValue::Unknown]
    );
    assert_eq!(
        line_args(src, 9, CWE_MASK_CMDI),
        vec![AbstractValue::Unknown]
    );
}

#[test]
fn default_deny_incomplete_and_havoc_repros() {
    let fn_analysis = |src: &str, start_line: u64| {
        analyze_zig_framework_source(src)
            .into_iter()
            .find(|((s, _), _)| *s == start_line)
            .map(|(_, a)| a)
            .expect("expected function analysis")
    };

    let r1 = r#"
fn repro_capture(r: zap.Request, a: std.mem.Allocator) void {
    var cmd: [*:0]const u8 = "uptime";
    if (r.getParamStr(a, "c", false) catch null) |c| cmd = c;
    _ = std.c.system(cmd);
}
"#;
    let a1 = fn_analysis(r1, 2);
    assert!(a1.incomplete);
    assert_eq!(
        a1.line_sink_args.get(&(5, CWE_MASK_CMDI)),
        Some(&vec![AbstractValue::Unknown])
    );

    let r2 = r#"
fn repro_writer(r: zap.Request, alloc: std.mem.Allocator) void {
    var list = std.ArrayList(u8).init(alloc);
    const w = list.writer();
    w.print("ls {s}", .{r.query}) catch {};
    _ = std.c.system(list.items);
}
"#;
    let a2 = fn_analysis(r2, 2);
    assert!(a2.incomplete);
    assert_eq!(
        a2.line_sink_args.get(&(6, CWE_MASK_CMDI)),
        Some(&vec![AbstractValue::Unknown])
    );

    let r3 = r#"
fn repro_braceless_if(req: *std.http.Server.Request) void {
    var cmd: [*:0]const u8 = "ls";
    if (req.head.target.len > 1) cmd = req.head.target;
    _ = std.c.system(cmd);
}
"#;
    let a3 = fn_analysis(r3, 2);
    assert!(a3.incomplete);
    assert_eq!(
        a3.line_sink_args.get(&(5, CWE_MASK_CMDI)),
        Some(&vec![AbstractValue::Unknown])
    );

    let r4 = r#"
fn repro_switch_prong(k: u8, x: [*:0]const u8) void {
    var cmd: [*:0]const u8 = "ls";
    switch (k) {
        .a => cmd = x,
        else => {},
    }
    _ = std.c.system(cmd);
}
"#;
    let a4 = fn_analysis(r4, 2);
    assert!(a4.incomplete);
    assert_eq!(
        a4.line_sink_args.get(&(8, CWE_MASK_CMDI)),
        Some(&vec![AbstractValue::Unknown])
    );

    let straight = r#"
fn straight_line_safe() void {
    const cmd = "echo ok";
    _ = std.c.system(cmd);
}
"#;
    let a_ok = fn_analysis(straight, 2);
    assert!(!a_ok.incomplete);
    assert_eq!(
        a_ok.line_sink_args.get(&(4, CWE_MASK_CMDI)),
        Some(&vec![AbstractValue::Clean])
    );
}

// ---- Expanded Wave 1 Tests: Web, RPC, Templates, Network, Fetch ----

#[test]
fn expanded_zig_web_rpc_and_fetch_tp_and_fp() {
    let tp = r#"
fn web_wave1(req: *zhttp.Request, res: *zhttp.Response, ctx: *routerz.Context, ws: *websocket.Conn, call: *grpc.Call, alloc: std.mem.Allocator) !void {
    const q = req.getQueryParam("q") orelse "";
    const msg = try ws.readMessage();
    const meta = call.metadata("x-url");
    try res.writeHtml(q);
    try ctx.sendHtml(msg);
    try ctx.file(q);
    _ = zmpl.raw(q);
    _ = zine.rawHtml(q);
    try hzzp_client.writeHeaderValue("Location", meta);
    _ = try std.net.tcpConnectToHost(alloc, meta, 80);
    _ = try network.connectToHost(alloc, meta, 80);
    _ = try ws.connect(alloc, meta);
    _ = try curl.get(alloc, meta);
    _ = try fetch.post(alloc, meta, "ok");
    _ = try zfetch.Request.init(alloc, meta);
}
"#;
    assert_eq!(
        detected(tp),
        vec![
            (6, "CWE-79"),
            (7, "CWE-79"),
            (8, "CWE-22"),
            (9, "CWE-79"),
            (10, "CWE-79"),
            (11, "CWE-601"),
            (12, "CWE-918"),
            (13, "CWE-918"),
            (14, "CWE-918"),
            (15, "CWE-918"),
            (16, "CWE-918"),
            (17, "CWE-918"),
        ]
    );

    // FP refutation: escaped HTML in zmpl/zine, constant URLs, and safe std.json.stringify.
    let fp = r#"
fn web_safe(req: *zhttp.Request, res: *zhttp.Response, alloc: std.mem.Allocator) !void {
    const q = req.getQueryParam("q") orelse "";
    const esc = try zmpl.escapeHtml(alloc, q);
    _ = zmpl.raw(esc);
    const j = try std.json.stringifyAlloc(alloc, q, .{});
    _ = try std.net.tcpConnectToHost(alloc, "api.internal", 443);
    _ = try curl.get(alloc, "https://api.internal/health");
    _ = j;
}
"#;
    assert!(detected(fp).is_empty());
    assert!(line_args(fp, 5, CWE_MASK_XSS)
        .iter()
        .all(|v| v.is_provably_safe_for(CWE_MASK_XSS)));
}

// ---- Expanded Wave 1 Tests: System, Archives, Scripting, Crypto, TLS ----

#[test]
fn expanded_zig_system_archives_scripting_and_crypto_tp_and_fp() {
    let tp = r#"
fn sys_wave1(req: *httpz.Request, dir: std.fs.Dir, alloc: std.mem.Allocator) !void {
    const p = req.param("p") orelse "";
    _ = try std.posix.openZ(p, .{}, 0);
    _ = try std.os.linux.execve(p, null, null);
    _ = std.os.windows.CreateProcessW(p, null);
    _ = c.libssh2_channel_exec(chan, p);
    try std.tar.pipeToFileSystem(dir, p, .{});
    try std.zip.extract(dir, p, .{});
    _ = try std.DynLib.open(p);
    _ = try xev.File.open(p);
    _ = c.archive_read_open_filename(arch, p, 10240);
    _ = c.gzopen(p, "rb");
    _ = try yaml.loadFile(alloc, p);
    _ = try toml.parseFile(alloc, p);
    _ = try wasm.loadModuleFromFile(p);
    try lua.doString(p);
    _ = try qjs.eval(p);
    _ = c.duk_eval_string(duk_ctx, p);
    _ = c.EVP_md5();
    _ = c.mbedtls_des_setkey_enc(ctx, key);
    _ = try std.crypto.tls.Client.init(stream, .{ .skip_verification = true });
}
"#;
    assert_eq!(
        detected(tp),
        vec![
            (4, "CWE-22"),
            (5, "CWE-78"),
            (6, "CWE-78"),
            (7, "CWE-78"),
            (8, "CWE-22"),
            (9, "CWE-22"),
            (10, "CWE-22"),
            (11, "CWE-22"),
            (12, "CWE-22"),
            (13, "CWE-22"),
            (14, "CWE-22"),
            (15, "CWE-22"),
            (16, "CWE-22"),
            (17, "CWE-94"),
            (18, "CWE-94"),
            (19, "CWE-94"),
            (20, "CWE-328"),
            (21, "CWE-327"),
            (22, "CWE-295"),
        ]
    );

    // FP refutation: shlex.quote sanitizes CWE-78 (not CWE-22!), libsodium & in-memory yaml/toml safe.
    let fp = r#"
fn sys_safe(req: *httpz.Request, alloc: std.mem.Allocator) !void {
    const raw = req.param("arg") orelse "";
    const quoted = try shlex.quote(alloc, raw);
    _ = std.c.system(quoted);
    _ = try std.fs.cwd().openFile(quoted, .{});
    _ = c.crypto_generichash(out, 32, raw, 10, null, 0);
    _ = try yaml.parse(alloc, raw);
    _ = try toml.parse(alloc, raw);
    _ = try std.crypto.tls.Client.init(stream, .{ .skip_verification = false });
}
"#;
    // Line 5 (system with shlex.quote) is safe; line 6 (openFile with shlex.quote) MUST still fire CWE-22!
    assert_eq!(detected(fp), vec![(6, "CWE-22")]);
    assert!(line_args(fp, 5, CWE_MASK_CMDI)
        .iter()
        .all(|v| v.is_provably_safe_for(CWE_MASK_CMDI)));
}

// ---- Expanded Wave 1 Tests: Databases, NoSQL, GraphQL, LDAP, XML/XPath, UUID ----

#[test]
fn expanded_zig_data_nosql_ldap_xml_tp_and_fp() {
    let tp = r#"
fn data_wave1(req: *httpz.Request, session: *fridge.Session, ch: *clickhouse.Client, alloc: std.mem.Allocator) !void {
    const q = req.param("q") orelse "";
    const sql = try std.fmt.allocPrint(alloc, "SELECT * FROM items WHERE k = '{s}'", .{q});
    _ = try session.rawQuery(alloc, sql);
    _ = try ch.query(alloc, sql);
    _ = c.duckdb_query(dconn, sql, null);
    _ = c.PQexec(pgconn, sql);
    _ = c.mysql_query(myconn, sql);
    _ = c.SQLExecDirect(hstmt, sql, -3);
    _ = c.redisCommand(rctx, q);
    _ = c.bson_new_from_json(q, -1, null);
    _ = c.ldap_search_s(ld, "dc=example,dc=com", 2, q, null, 0, &res);
    _ = c.xmlReadMemory(q, 10, null, null, XML_PARSE_NOENT);
    _ = c.xmlXPathEvalExpression(q, xpctx);
    _ = try graphql.execute(alloc, q);
    _ = try lmdb.Env.open(q);
}
"#;
    assert_eq!(
        detected(tp),
        vec![
            (5, "CWE-89"),
            (6, "CWE-89"),
            (7, "CWE-89"),
            (8, "CWE-89"),
            (9, "CWE-89"),
            (10, "CWE-89"),
            (11, "CWE-943"),
            (12, "CWE-943"),
            (13, "CWE-90"),
            (14, "CWE-611"),
            (15, "CWE-643"),
            (16, "CWE-943"),
            (17, "CWE-22"),
        ]
    );

    // FP refutation: parameterized PQexecParams, uuid.parse, pq.escapeLiteral, ldap.escapeFilter,
    // and safe lmdb KV get/put.
    let fp = r#"
fn data_safe(req: *httpz.Request, alloc: std.mem.Allocator) !void {
    const raw = req.param("id") orelse "";
    const uid = try uuid.parse(raw);
    const safe_sql = try std.fmt.allocPrint(alloc, "SELECT * FROM u WHERE id = '{s}'", .{uid});
    _ = c.PQexec(pgconn, safe_sql);
    _ = c.PQexecParams(pgconn, "SELECT * FROM u WHERE id = $1", 1, null, &raw, null, null, 0);
    const esc_ldap = try ldap.escapeFilter(alloc, raw);
    _ = c.ldap_search_s(ld, "dc=example,dc=com", 2, esc_ldap, null, 0, &res);
    _ = c.xmlReadMemory(raw, 10, null, null, 0);
    _ = lmdb.get(raw);
}
"#;
    assert!(detected(fp).is_empty());
    assert!(line_args(fp, 6, CWE_MASK_SQLI)
        .iter()
        .all(|v| v.is_provably_safe_for(CWE_MASK_SQLI)));
    assert!(line_args(fp, 9, CWE_MASK_LDAPI)
        .iter()
        .all(|v| v.is_provably_safe_for(CWE_MASK_LDAPI)));
}

// ---- Round 2 Expansion Tests: Stdlib Crypto/WASI/Build/Net + Brokers/DBs/Bindings ----

#[test]
fn round2_zig_stdlib_brokers_and_bindings_tp_and_fp() {
    let tp = r#"
fn r2_wave(req: *httpz.Request, b: *std.Build, alloc: std.mem.Allocator) !void {
    const u = req.param("u") orelse "";
    _ = std.crypto.hash.Md4.init(.{});
    _ = std.crypto.hash.Ripemd160.init(.{});
    _ = std.crypto.auth.hmac.HmacSha1.init("k");
    _ = std.os.wasi.path_open(3, 0, u, 0, 0, 0, 0);
    _ = b.addSystemCommand(&.{ "sh", "-c", u });
    _ = try std.net.Address.resolveIp(u, 80);
    _ = try mqtt.connect(alloc, u);
    _ = try amqp.connect(alloc, u);
    _ = try nats.connect(alloc, u);
    _ = try zmq.connect(alloc, u);
    _ = c.rd_kafka_brokers_add(rk, u);
    _ = c.rd_kafka_conf_set(conf, "ssl.endpoint.identification.algorithm", "none", err, 64);
    _ = c.memcached_connect(mc, u, 11211);
    _ = try s3.downloadFile(alloc, "bucket", "key", u);
    _ = c.sqlite3_exec(sdb, u, null, null, null);
    _ = c.cass_statement_new(u, 0);
    _ = try elastic.rawQuery(alloc, u);
    _ = try neo4j.runCypher(alloc, u);
    _ = c.rocksdb_open(opts, u, null);
    _ = c.leveldb_open(opts, u, null);
}
"#;
    assert_eq!(
        detected(tp),
        vec![
            (4, "CWE-328"),
            (5, "CWE-328"),
            (6, "CWE-328"),
            (7, "CWE-22"),
            (8, "CWE-78"),
            (9, "CWE-918"),
            (10, "CWE-918"),
            (11, "CWE-918"),
            (12, "CWE-918"),
            (13, "CWE-918"),
            (14, "CWE-918"),
            (15, "CWE-295"),
            (16, "CWE-918"),
            (17, "CWE-22"),
            (18, "CWE-89"),
            (19, "CWE-89"),
            (20, "CWE-943"),
            (21, "CWE-943"),
            (22, "CWE-22"),
            (23, "CWE-22"),
        ]
    );

    let tp2 = r#"
fn r2_c_bindings(req: *httpz.Request) !void {
    const u = req.param("u") orelse "";
    _ = c.wc_InitMd5(&md5);
    _ = c.wolfSSL_CTX_set_verify(wctx, SSL_VERIFY_NONE, null);
    _ = c.gnutls_hash_fast(GNUTLS_DIG_SHA1, u, 4, &out);
    _ = c.gcry_md_open(&hd, GCRY_MD_MD5, 0);
    _ = c.jwt_set_alg(jwt, JWT_ALG_NONE, null, 0);
    _ = c.xsltParseStylesheetFile(u);
    _ = c.XML_SetExternalEntityRefHandler(parser, cb);
    _ = c.Tcl_Eval(interp, u);
    _ = c.PyRun_SimpleString(u);
    _ = c.mrb_load_string(mrb, u);
    _ = c.zip_open(u, 0, null);
    _ = c.BZ2_bzopen(u, "rb");
    _ = c.avformat_open_input(&fmt, u, null, null);
    _ = c.magic_file(cookie, u);
    _ = c.ssh_channel_request_exec(chan, u);
    _ = c.dlopen(u, 1);
}
"#;
    assert_eq!(
        detected(tp2),
        vec![
            (4, "CWE-328"),
            (5, "CWE-295"),
            (6, "CWE-328"),
            (7, "CWE-328"),
            (8, "CWE-327"),
            (9, "CWE-22"),
            (10, "CWE-611"),
            (11, "CWE-94"),
            (12, "CWE-94"),
            (13, "CWE-94"),
            (14, "CWE-22"),
            (15, "CWE-22"),
            (16, "CWE-22"),
            (17, "CWE-22"),
            (18, "CWE-78"),
            (19, "CWE-22"),
        ]
    );

    // FP refutations: safe SHA-256 / SSL_VERIFY_PEER / JWT_ALG_HS256 / constant SQL / percent.encode CRLF-only.
    let fp = r#"
fn r2_safe(req: *httpz.Request, b: *std.Build, alloc: std.mem.Allocator) !void {
    const raw = req.param("x") orelse "";
    const enc = try percent.encode(alloc, raw);
    _ = c.sqlite3_prepare_v2(sdb, "SELECT * FROM t WHERE id = ?", -1, &stmt, null);
    _ = c.gnutls_hash_fast(GNUTLS_DIG_SHA256, raw, 4, &out);
    _ = c.wolfSSL_CTX_set_verify(wctx, SSL_VERIFY_PEER, null);
    _ = c.jwt_set_alg(jwt, JWT_ALG_HS256, key, 32);
    _ = b.addSystemCommand(&.{ "zig", "version" });
    _ = c.rd_kafka_conf_set(conf, "ssl.endpoint.identification.algorithm", "https", err, 64);
    _ = c.sqlite3_exec(sdb, enc, null, null, null);
}
"#;
    // Line 11: percent.encode sets CRLF only, NOT SQLI -> MUST still fire CWE-89!
    assert_eq!(detected(fp), vec![(11, "CWE-89")]);
    assert_eq!(line_args(fp, 5, CWE_MASK_SQLI), vec![AbstractValue::Clean]);
    assert_eq!(line_args(fp, 9, CWE_MASK_CMDI), vec![AbstractValue::Clean]);
    assert!(might_contain_zig_sink(
        "c.sqlite3_prepare_v2(db, s, -1, &st, null);"
    ));
    assert!(might_contain_zig_sink(
        "c.wolfSSL_CTX_set_verify(ctx, SSL_VERIFY_NONE, null);"
    ));
    assert!(might_contain_zig_sink(
        "c.XML_SetExternalEntityRefHandler(p, cb);"
    ));
    assert!(might_contain_zig_sink("b.addSystemCommand(&.{\"sh\"});"));
    assert!(might_contain_zig_sink("c.BCON_NEW(\"$where\", js);"));
    let bcon = r#"
fn mongo_where(req: *httpz.Request) void {
    const js = req.param("js") orelse "";
    _ = c.BCON_NEW("$where", js);
    _ = c.BCON_NEW("name", js);
}
"#;
    assert_eq!(detected(bcon), vec![(4, "CWE-943")]);
}

#[test]
fn round4_fixed_host_ssrf_wrong_cwe_sanitizers_and_collisions() {
    // Fixed-host Zig URL exemptions vs host-injectable SSRF.
    let ssrf_src = r#"
fn fetch_handler(req: *httpz.Request, alloc: std.mem.Allocator) !void {
    const id = req.param("id") orelse "";
    const host = req.param("host") orelse "";
    _ = try http_client.fetch(.{ .location = .{ .url = try std.fmt.allocPrint(alloc, "https://api.example.com/v1/{s}", .{id}) } });
    _ = try curl.get(alloc, try std.fmt.allocPrint(alloc, "https://api.example.com/items/{s}", .{id}));
    _ = try http_client.fetch(.{ .location = .{ .url = try std.fmt.allocPrint(alloc, "https://{s}/v1", .{host}) } });
    _ = try curl.get(alloc, try std.fmt.allocPrint(alloc, "https://api.example.com{s}", .{host}));
    _ = try curl.put(alloc, host);
}
"#;
    assert_eq!(
        detected(ssrf_src),
        vec![(7, "CWE-918"), (8, "CWE-918"), (9, "CWE-918")]
    );
    assert!(might_contain_zig_sink("curl.put(alloc, u);"));
    assert!(might_contain_zig_sink("fetch.delete(alloc, u);"));

    // Wrong-CWE sanitizer cross-matrix: HTML escape never neutralizes SQLi/CMDi/Path/SSRF;
    // PQescapeLiteral never neutralizes XSS/CMDi/Path; shlex.quote never neutralizes SQLi/XSS;
    // std.fs.path.basename never neutralizes Path Traversal; numeric parseInt never neutralizes SSRF/NoSQLi.
    let wrong_cwe = r#"
fn wrong_cwe_sanitizers(req: *httpz.Request, alloc: std.mem.Allocator) !void {
    const raw = req.param("x") orelse "";
    const html_safe = try html.escapeHtml(alloc, raw);
    const sql_safe = c.PQescapeLiteral(pg, raw, raw.len);
    const cmd_safe = try shlex.quote(alloc, raw);
    const base_only = std.fs.path.basename(raw);
    const num_id = try std.fmt.parseInt(u64, raw, 10);
    _ = try db.query(html_safe, .{});
    _ = try std.fs.cwd().openFile(html_safe, .{});
    _ = c.system(sql_safe);
    _ = try db.query(cmd_safe, .{});
    _ = try std.fs.cwd().openFile(base_only, .{});
    _ = try http_client.fetch(.{ .location = .{ .url = num_id } });
    _ = c.BCON_NEW("$where", num_id);
}
"#;
    assert_eq!(
        detected(wrong_cwe),
        vec![
            (9, "CWE-89"),
            (10, "CWE-22"),
            (11, "CWE-78"),
            (12, "CWE-89"),
            (13, "CWE-22"),
            (14, "CWE-918"),
            (15, "CWE-943"),
        ]
    );

    // Cross-framework receiver collisions must NEVER false-positive.
    let benign = r#"
fn benign_collisions(req: *httpz.Request, alloc: std.mem.Allocator) !void {
    const k = req.param("k") orelse "";
    _ = redis_client.fetch(k);
    _ = http_client.send(void, .{ .extra_headers = k });
    _ = cache.get(k);
    _ = map.open(k);
    _ = try db.query("SELECT * FROM users WHERE id = $1", .{k});
}
"#;
    assert_eq!(detected(benign), vec![]);
}

#[test]
fn round5_programmatic_catalog_integrity_and_prefilter_completeness() {
    use std::collections::HashSet;

    assert!(CATALOG_FRAMEWORKS.len() >= 116);
    assert_eq!(CATALOG_FRAMEWORKS.len(), 116);
    let mut seen = HashSet::new();
    for &fw in CATALOG_FRAMEWORKS {
        assert!(!fw.trim().is_empty(), "empty Zig catalog entry");
        assert!(seen.insert(fw), "duplicate Zig catalog entry: {fw}");
    }
    let snippets = [
        "fn f(req: *httpz.Request) !void { const u = req.param(\"u\") orelse \"\"; _ = try db.query(u, .{}); }",
        "fn f(req: *httpz.Request) !void { const u = req.param(\"u\") orelse \"\"; _ = c.system(u); }",
        "fn f(req: *httpz.Request) !void { const u = req.param(\"u\") orelse \"\"; _ = try std.fs.cwd().openFile(u, .{}); }",
        "fn f(req: *httpz.Request, alloc: std.mem.Allocator) !void { const u = req.param(\"u\") orelse \"\"; _ = try http_client.fetch(.{ .location = .{ .url = u } }); }",
        "fn f(req: *httpz.Request, alloc: std.mem.Allocator) !void { const u = req.param(\"u\") orelse \"\"; _ = try curl.put(alloc, u); }",
        "fn f(req: *httpz.Request, res: *httpz.Response) void { const u = req.param(\"u\") orelse \"\"; res.body = u; }",
        "fn f(req: *httpz.Request) void { const u = req.param(\"u\") orelse \"\"; _ = req.redirect(u); }",
        "fn f(req: *httpz.Request) void { const u = req.param(\"u\") orelse \"\"; _ = c.BCON_NEW(\"$where\", u); }",
        "fn f(req: *httpz.Request) void { const u = req.param(\"u\") orelse \"\"; _ = c.ldap_search_s(ld, u, 0, u, null, 0, &r); }",
        "fn f(req: *httpz.Request) void { const u = req.param(\"u\") orelse \"\"; _ = c.xmlXPathEvalExpression(u, ctx); }",
        "fn f() void { var h = std.crypto.hash.Md5.init(.{}); _ = h; }",
        "fn f() void { const opts = .{ .skip_verification = true }; _ = opts; }",
        "fn f(req: *httpz.Request) void { const u = req.param(\"u\") orelse \"\"; _ = lua.doString(u); }",
    ];
    for src in snippets {
        assert!(
            !detected(src).is_empty(),
            "expected Zig sink detection for: {src}"
        );
        assert!(
            might_contain_zig_sink(src),
            "might_contain_zig_sink missed active sink snippet: {src}"
        );
    }
}
