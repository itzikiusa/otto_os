//! End-to-end TP & TN unit tests for `@sast-sys` upgrades across C#, Rust, C, C++, Zig,
//! and multi-hop cross-file taint propagation (`sys_project`).

use std::path::PathBuf;

use super::{analyze_poly_source, sys_cross_file_sinks, PolyLang};
use crate::verifier::VerifyOptions;

fn hits(lang: PolyLang, src: &str, cwe: &str) -> Vec<u64> {
    let mut lines: Vec<u64> = analyze_poly_source(lang, src, None, true)
        .expect("parse poly")
        .iter()
        .flat_map(|(_, a)| &a.detected_sinks)
        .filter(|s| s.cwe == cwe)
        .map(|s| s.line)
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

fn cross_hits(files: &[(&str, &str)]) -> Vec<(String, u64, &'static str)> {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut list: Vec<(String, PathBuf)> = Vec::new();
    for (rel, content) in files {
        let abs = dir.path().join(rel);
        if let Some(parent) = abs.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&abs, content).unwrap();
        list.push(((*rel).to_owned(), abs));
    }
    let map = sys_cross_file_sinks(dir.path(), &list, &VerifyOptions::default());
    let mut out = Vec::new();
    for (rel, sinks) in map {
        for s in sinks {
            out.push((rel.clone(), s.line, s.cwe));
        }
    }
    out.sort();
    out
}

#[test]
fn rust_new_detectors_and_precision_tns() {
    let src = r#"
use axum::extract::{Query, State};
use axum::response::{Html, Redirect};
use regex::Regex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

async fn search(Query(q): Query<HashMap<String, String>>) -> Html<String> {
    if let Some(pat) = q.get("pat") {
        let _re = Regex::new(pat).unwrap();
        let _safe_re = Regex::new(&regex::escape(pat)).unwrap();
    }
    let _lit_re = Regex::new(r"^[a-z0-9]+$").unwrap();
    if let Some(file) = q.get("file") {
        let p = Path::new("/var/data").join(file);
        let _ = std::fs::read_to_string(&p);
    }
    if let Some(file) = q.get("safe_file") {
        let base = std::fs::canonicalize("/var/data").unwrap();
        let target = base.join(file).canonicalize().unwrap();
        if !target.starts_with(&base) { return Html("nope".into()); }
        let _ = std::fs::read_to_string(&target);
    }
    if let Some(cmd) = q.get("cmd") {
        let mut c = Command::new("/bin/sh");
        c.arg("-c");
        c.arg(format!("echo {}", cmd));
    }
    let mut sql = String::from("SELECT * FROM users WHERE name = '");
    if let Some(name) = q.get("name") {
        sql.push_str(name);
    }
    let _ = sqlx::query(&sql);
    let _ = sqlx::query("SELECT * FROM users WHERE name = $1").bind(q.get("name"));
    Html(format!("<h1>{}</h1>", q.get("name").unwrap()))
}

#[get("/users/<name>")]
fn rocket_user(name: String) {
    let _ = std::fs::read_to_string(PathBuf::from("/srv").join(&name));
}

fn jwt_bad(tok: &str) {
    let _ = jsonwebtoken::dangerous_insecure_decode::<serde_json::Value>(tok);
    let _k = jsonwebtoken::EncodingKey::from_secret(b"super-secret-prod-key-12345");
}

fn generate_session_token() -> u64 {
    let mut rng = rand::rngs::SmallRng::seed_from_u64(42);
    rng.next_u64()
}

fn roll_dice() -> u64 {
    let mut rng = rand::rngs::SmallRng::seed_from_u64(42);
    rng.next_u64()
}
"#;
    assert_eq!(hits(PolyLang::Rust, src, "CWE-1333"), vec![11]);
    assert_eq!(hits(PolyLang::Rust, src, "CWE-22"), vec![17, 41]);
    assert_eq!(hits(PolyLang::Rust, src, "CWE-78"), vec![28]);
    assert_eq!(hits(PolyLang::Rust, src, "CWE-89"), vec![34]);
    assert_eq!(hits(PolyLang::Rust, src, "CWE-79"), vec![36]);
    assert_eq!(hits(PolyLang::Rust, src, "CWE-347"), vec![45]);
    assert_eq!(hits(PolyLang::Rust, src, "CWE-798"), vec![46]);
    assert_eq!(hits(PolyLang::Rust, src, "CWE-338"), vec![50]);
}

#[test]
fn csharp_minimal_api_jwt_typenamehandling_and_httpclientfactory() {
    let src = r#"
using Microsoft.AspNetCore.Builder;
using Microsoft.IdentityModel.Tokens;
using Newtonsoft.Json;
using System.Data.SqlClient;
using System.Net.Http;
using System.Text;

var app = WebApplication.CreateBuilder(args).Build();
app.MapGet("/search", async (string q, IHttpClientFactory factory, SqlConnection conn) => {
    var cmd = new SqlCommand("SELECT * FROM Users WHERE Name = '" + q + "'", conn);
    var client = factory.CreateClient();
    await client.GetStringAsync(q);
});

class AuthSetup {
    public void Configure() {
        var settings = new JsonSerializerSettings {
            TypeNameHandling = TypeNameHandling.All
        };
        var tvp = new TokenValidationParameters {
            ValidateIssuerSigningKey = false,
            ValidateLifetime = false,
            IssuerSigningKey = new SymmetricSecurityKey(Encoding.UTF8.GetBytes("my-super-secret-signing-key-99"))
        };
    }

    public void SafeDeserialize(string json) {
        var settings = new JsonSerializerSettings {
            TypeNameHandling = TypeNameHandling.None
        };
        JsonConvert.DeserializeObject(json, settings);
    }
}
"#;
    assert_eq!(hits(PolyLang::CSharp, src, "CWE-89"), vec![11]);
    assert_eq!(hits(PolyLang::CSharp, src, "CWE-918"), vec![13]);
    assert_eq!(hits(PolyLang::CSharp, src, "CWE-502"), vec![19]);
    assert_eq!(hits(PolyLang::CSharp, src, "CWE-347"), vec![22, 23]);
    assert_eq!(hits(PolyLang::CSharp, src, "CWE-798"), vec![24]);
}

#[test]
fn c_and_cpp_new_detectors_and_precision_tns() {
    let c_src = r#"
void bad_tls(CURL *curl) {
    curl_easy_setopt(curl, CURLOPT_SSL_VERIFYPEER, 0L);
    curl_easy_setopt(curl, CURLOPT_SSL_VERIFYHOST, 0L);
    curl_easy_setopt(curl, CURLOPT_SSL_VERIFYPEER, 1L);
}

void bad_mem(int sock) {
    char len_str[32];
    recv(sock, len_str, sizeof(len_str), 0);
    int n = atoi(len_str);
    char buf[64];
    char data[256];
    recv(sock, data, sizeof(data), 0);
    memcpy(buf, data, n);
    void *arr = malloc(n * sizeof(int));
    char *heap = malloc(64);
    strcpy(heap, data);
}

void safe_mem(int sock) {
    char len_str[32];
    recv(sock, len_str, sizeof(len_str), 0);
    int n = atoi(len_str);
    char buf[64];
    char data[256];
    recv(sock, data, sizeof(data), 0);
    if (n > 0 && n <= sizeof(buf)) {
        memcpy(buf, data, n);
    }
    if (n > 0 && n < 1024) {
        void *arr = malloc(n * sizeof(int));
    }
}

int generate_csrf_token(void) {
    return rand();
}

int roll_game_die(void) {
    return rand() % 6;
}
"#;
    assert_eq!(hits(PolyLang::C, c_src, "CWE-295"), vec![3, 4]);
    assert_eq!(hits(PolyLang::C, c_src, "CWE-120"), vec![15, 18]);
    assert_eq!(hits(PolyLang::C, c_src, "CWE-190"), vec![16]);
    assert_eq!(hits(PolyLang::C, c_src, "CWE-338"), vec![37]);

    let cpp_src = r#"
void handle_cpp(const httplib::Request& req, httplib::Response& res, sqlite3* db) {
    auto name = req.get_param_value("name");
    std::ostringstream oss;
    oss << "SELECT * FROM users WHERE name = '" << name << "'";
    sqlite3_exec(db, oss.str().c_str(), nullptr, nullptr, nullptr);
    auto base = std::filesystem::path("/var/data/");
    auto canonical = std::filesystem::weakly_canonical(base / name);
    if (canonical.string().rfind("/var/data/", 0) != 0) { return; }
    std::ifstream safe_in(canonical);
}

void crow_xss(const crow::request& req, crow::response& res) {
    auto q = req.url_params.get("q");
    res.write(q);
}
"#;
    assert_eq!(hits(PolyLang::Cpp, cpp_src, "CWE-89"), vec![6]);
    assert!(hits(PolyLang::Cpp, cpp_src, "CWE-22").is_empty());
    assert_eq!(hits(PolyLang::Cpp, cpp_src, "CWE-79"), vec![15]);
}

#[test]
fn zig_prng_path_guard_and_safe_child_argv() {
    let src = r#"
fn safe_open(req: *http.Request, alloc: std.mem.Allocator) !void {
    const file = req.param("file") orelse "";
    const resolved = try std.fs.path.resolve(alloc, &.{ "/var/data/", file });
    if (!std.mem.startsWith(u8, resolved, "/var/data/")) return error.Forbidden;
    _ = try std.fs.cwd().openFile(resolved, .{});
}

fn safe_child(req: *http.Request, alloc: std.mem.Allocator) !void {
    const arg = req.param("arg") orelse "";
    var child = std.process.Child.init(&.{ "echo", arg }, alloc);
    _ = try child.spawn();
}

fn generate_api_token() u64 {
    var prng = std.Random.DefaultPrng.init(12345);
    return prng.random().int(u64);
}

fn shuffle_cards() u64 {
    var prng = std.Random.DefaultPrng.init(12345);
    return prng.random().int(u64);
}
"#;
    let found: Vec<(u64, &'static str)> =
        crate::verifier::frameworks::zig::analyze_zig_framework_source(src)
            .into_iter()
            .flat_map(|(_, a)| a.detected_sinks.into_iter().map(|s| (s.line, s.cwe)))
            .collect();
    assert_eq!(found, vec![(16, "CWE-338")]);
}

#[test]
fn cross_file_csharp_controller_service_repo_tp_and_tn() {
    let found = cross_hits(&[
        (
            "Controllers/UsersController.cs",
            r#"
using Microsoft.AspNetCore.Mvc;
public class UsersController : ControllerBase {
    private readonly IUserService _service;
    [HttpGet]
    public IActionResult Search(string q) {
        _service.FindUnsafe(q);
        _service.FindSafe(q);
        return Ok();
    }
}
"#,
        ),
        (
            "Services/UserService.cs",
            r#"
public class UserService : IUserService {
    private readonly IUserRepository _repo;
    public void FindUnsafe(string query) => _repo.QueryUnsafe(query);
    public void FindSafe(string query) => _repo.QuerySafe(query);
}
"#,
        ),
        (
            "Repositories/UserRepository.cs",
            r#"
using System.Data.SqlClient;
public class UserRepository : IUserRepository {
    private readonly SqlConnection _conn;
    public void QueryUnsafe(string name) {
        new SqlCommand("SELECT * FROM Users WHERE Name = '" + name + "'", _conn);
    }
    public void QuerySafe(string name) {
        var cmd = new SqlCommand("SELECT * FROM Users WHERE Name = @name", _conn);
    }
}
"#,
        ),
    ]);
    assert_eq!(
        found,
        vec![("Repositories/UserRepository.cs".to_owned(), 6, "CWE-89")]
    );
}

#[test]
fn cross_file_rust_handler_service_repo_tp_and_tn() {
    let found = cross_hits(&[
        (
            "src/handlers.rs",
            r#"
use axum::extract::Query;
use std::collections::HashMap;
pub async fn handle(Query(q): Query<HashMap<String, String>>) {
    if let Some(name) = q.get("name") {
        crate::service::run_unsafe(name).await;
        crate::service::run_safe(name).await;
    }
}
"#,
        ),
        (
            "src/service.rs",
            r#"
pub async fn run_unsafe(name: &str) {
    crate::repo::exec_cmd(name);
}
pub async fn run_safe(name: &str) {
    crate::repo::query_safe(name).await;
}
"#,
        ),
        (
            "src/repo.rs",
            r#"
use std::process::Command;
pub fn exec_cmd(arg: &str) {
    let _ = Command::new("sh").arg("-c").arg(arg).output();
}
pub async fn query_safe(name: &str) {
    let _ = sqlx::query("SELECT * FROM users WHERE name = $1").bind(name);
}
"#,
        ),
    ]);
    assert_eq!(found, vec![("src/repo.rs".to_owned(), 4, "CWE-78")]);
}

#[test]
fn cross_file_cpp_and_zig_tp_and_tn() {
    let cpp_found = cross_hits(&[
        (
            "routes.cpp",
            r#"
void handle(const httplib::Request& req) {
    auto q = req.get_param_value("q");
    run_unsafe_sql(q);
    run_safe_sql(q);
}
"#,
        ),
        (
            "db.cpp",
            r#"
void run_unsafe_sql(const std::string& name) {
    std::string sql = "SELECT * FROM users WHERE name = '" + name + "'";
    sqlite3_exec(db, sql.c_str(), nullptr, nullptr, nullptr);
}
void run_safe_sql(const std::string& name) {
    sqlite3_prepare_v2(db, "SELECT * FROM users WHERE name = ?", -1, &stmt, nullptr);
    sqlite3_bind_text(stmt, 1, name.c_str(), -1, nullptr);
}
"#,
        ),
    ]);
    assert_eq!(cpp_found, vec![("db.cpp".to_owned(), 4, "CWE-89")]);

    let zig_found = cross_hits(&[
        (
            "handlers.zig",
            r#"
pub fn handle(req: *http.Request, alloc: std.mem.Allocator) !void {
    const file = req.param("file") orelse "";
    try storage.load_unsafe(file);
    try storage.load_safe(alloc, file);
}
"#,
        ),
        (
            "storage.zig",
            r#"
pub fn load_unsafe(path: []const u8) !void {
    _ = try std.fs.cwd().openFile(path, .{});
}
pub fn load_safe(alloc: std.mem.Allocator, path: []const u8) !void {
    const resolved = try std.fs.path.resolve(alloc, &.{ "/var/data/", path });
    if (!std.mem.startsWith(u8, resolved, "/var/data/")) return error.Forbidden;
    _ = try std.fs.cwd().openFile(resolved, .{});
}
"#,
        ),
    ]);
    assert_eq!(zig_found, vec![("storage.zig".to_owned(), 3, "CWE-22")]);
}

#[test]
fn round2_bench_parity_all_five_languages_plus_svelte_angular() {
    // 1. C#: WeakCryptoAndTls (`new Random().Next()`), Minimal API SQLi, cross-file Controller->Service->Repo, and SafeController TNs
    let cs_weak = r#"
using System;
using System.Net.Http;
using System.Security.Cryptography;
using System.Text;
public class AccountController {
    public byte[] WeakCryptoAndTls(string input) {
        var handler = new HttpClientHandler {
            ServerCertificateCustomValidationCallback = (_, _, _, _) => true
        };
        using var md5 = MD5.Create();
        var rng = new Random().Next();
        return md5.ComputeHash(Encoding.UTF8.GetBytes(input + rng + handler.GetHashCode()));
    }
}
"#;
    assert_eq!(hits(PolyLang::CSharp, cs_weak, "CWE-338"), vec![12]);
    assert_eq!(hits(PolyLang::CSharp, cs_weak, "CWE-328"), vec![11]);
    assert_eq!(hits(PolyLang::CSharp, cs_weak, "CWE-295"), vec![9]);

    let cs_minimal = r#"
using System.Data.SqlClient;
using Microsoft.AspNetCore.Builder;
public static class MinimalRoutes {
    public static void Map(WebApplication app, SqlConnection conn) {
        app.MapGet("/minimal/orders", (string code) => {
            var cmd = new SqlCommand("SELECT * FROM Orders WHERE Code = '" + code + "'", conn);
            return cmd.ExecuteScalar();
        });
    }
}
"#;
    assert_eq!(hits(PolyLang::CSharp, cs_minimal, "CWE-89"), vec![7, 8]);

    let cs_xfile = cross_hits(&[
        (
            "Controllers/InvoiceController.cs",
            r#"
using Microsoft.AspNetCore.Mvc;
public class InvoiceController : ControllerBase {
    private readonly InvoiceService _service;
    [HttpGet]
    public object Lookup([FromQuery] string invoiceNo) {
        return _service.GetInvoice(invoiceNo);
    }
}
"#,
        ),
        (
            "Services/InvoiceService.cs",
            r#"
public class InvoiceService {
    private readonly InvoiceRepository _repo;
    public object GetInvoice(string invoiceNo) {
        return _repo.QueryInvoice(invoiceNo.Trim());
    }
}
"#,
        ),
        (
            "Repositories/InvoiceRepository.cs",
            r#"
using System.Data.SqlClient;
public class InvoiceRepository {
    private readonly SqlConnection _conn;
    public object QueryInvoice(string invoiceNo) {
        var cmd = new SqlCommand("SELECT * FROM Invoices WHERE Number = '" + invoiceNo + "'", _conn);
        return cmd.ExecuteScalar();
    }
}
"#,
        ),
    ]);
    assert_eq!(
        cs_xfile,
        vec![
            ("Repositories/InvoiceRepository.cs".to_owned(), 6, "CWE-89"),
            ("Repositories/InvoiceRepository.cs".to_owned(), 7, "CWE-89"),
        ]
    );

    // 2. Rust: safe_path (`canonicalize().ok()?` + `starts_with(&base)`), safe_redirect (`p.next.starts_with('/') && !p.next.starts_with("//")`), ReDoS, cross-file async `.await`
    let rs_safe = r#"
use axum::extract::Query;
use axum::response::Redirect;
use std::fs;
use std::path::PathBuf;
pub struct SafeParams { pub file: String, pub next: String }
pub fn safe_path(Query(p): Query<SafeParams>) -> Option<String> {
    let base = PathBuf::from("/var/data").canonicalize().ok()?;
    let target = base.join(&p.file).canonicalize().ok()?;
    if !target.starts_with(&base) {
        return None;
    }
    fs::read_to_string(target).ok()
}
pub fn safe_redirect(Query(p): Query<SafeParams>) -> Redirect {
    if p.next.starts_with('/') && !p.next.starts_with("//") {
        Redirect::to(&p.next)
    } else {
        Redirect::to("/home")
    }
}
"#;
    assert!(hits(PolyLang::Rust, rs_safe, "CWE-22").is_empty());
    assert!(hits(PolyLang::Rust, rs_safe, "CWE-601").is_empty());

    let rs_xfile = cross_hits(&[
        (
            "src/handlers/user_handler.rs",
            r#"
use axum::extract::Query;
pub struct Lookup { pub email: String }
pub async fn get_account(Query(q): Query<Lookup>, pool: &sqlx::PgPool) {
    load_account(&q.email, pool).await;
}
"#,
        ),
        (
            "src/services/user_service.rs",
            r#"
pub async fn load_account(email: &str, pool: &sqlx::PgPool) {
    let clean = email.trim();
    query_account_raw(clean, pool).await;
}
"#,
        ),
        (
            "src/repo/user_repo.rs",
            r#"
pub async fn query_account_raw(email: &str, pool: &sqlx::PgPool) {
    let sql = format!("SELECT id FROM accounts WHERE email = '{}'", email);
    let _ = sqlx::query(&sql).fetch_all(pool).await;
}
"#,
        ),
    ]);
    assert_eq!(
        rs_xfile,
        vec![("src/repo/user_repo.rs".to_owned(), 4, "CWE-89")]
    );

    // 3. C: standalone exported API TPs + safe_utils TNs
    let c_api = r#"
void copy_username(const char *user_input) {
    char buf[64];
    strcpy(buf, user_input);
}
void format_greeting(const char *user_input) {
    char out[64];
    sprintf(out, "Hello %s", user_input);
}
void log_user_msg(const char *user_msg) {
    printf(user_msg);
}
void run_host_check(const char *host) {
    char cmd[256];
    snprintf(cmd, sizeof(cmd), "ping -c 1 %s", host);
    system(cmd);
}
void read_report_file(const char *filename) {
    char path[256];
    snprintf(path, sizeof(path), "/var/reports/%s", filename);
    FILE *fp = fopen(path, "r");
    if (fp) fclose(fp);
}
void query_user_sqli(sqlite3 *db, const char *username) {
    char sql[512];
    snprintf(sql, sizeof(sql), "SELECT * FROM users WHERE name = '%s'", username);
    sqlite3_exec(db, sql, NULL, NULL, NULL);
}
void weak_tls(CURL *curl) {
    curl_easy_setopt(curl, CURLOPT_SSL_VERIFYPEER, 0L);
}
"#;
    assert_eq!(hits(PolyLang::C, c_api, "CWE-120"), vec![4, 8]);
    assert_eq!(hits(PolyLang::C, c_api, "CWE-134"), vec![11]);
    assert_eq!(hits(PolyLang::C, c_api, "CWE-78"), vec![16]);
    assert_eq!(hits(PolyLang::C, c_api, "CWE-22"), vec![21]);
    assert_eq!(hits(PolyLang::C, c_api, "CWE-89"), vec![27]);
    assert_eq!(hits(PolyLang::C, c_api, "CWE-295"), vec![30]);

    let c_safe = r#"
void safe_copy_and_log(const char *user_input) {
    char buf[64];
    snprintf(buf, sizeof(buf), "%s", user_input);
    printf("%s\n", buf);
}
void safe_memcpy_bounded(const char *src, size_t len) {
    char dst[128];
    if (len < sizeof(dst)) {
        memcpy(dst, src, len);
        dst[len] = '\0';
    }
}
void safe_query_user(sqlite3 *db, const char *username) {
    sqlite3_stmt *stmt = NULL;
    if (sqlite3_prepare_v2(db, "SELECT * FROM users WHERE name = ?", -1, &stmt, NULL) == SQLITE_OK) {
        sqlite3_bind_text(stmt, 1, username, -1, SQLITE_TRANSIENT);
    }
}
"#;
    for cwe in [
        "CWE-120", "CWE-134", "CWE-89", "CWE-22", "CWE-78", "CWE-295",
    ] {
        assert!(hits(PolyLang::C, c_safe, cwe).is_empty(), "FP on {cwe}");
    }

    // 4. C++: Crow 2-arg XSS, standalone strcpy/printf/TLS, and safe weakly_canonical + rfind TN
    let cpp_api = r#"
void register_crow_routes(crow::SimpleApp& app) {
    CROW_ROUTE(app, "/users")
    ([](const crow::request& req) {
        std::string name = req.url_params.get("name");
        return crow::response(200, "<h1>" + name + "</h1>");
    });
}
void cpp_memory(const std::string& input, CURL* curl) {
    char buf[32];
    std::strcpy(buf, input.c_str());
    std::printf(input.c_str());
    curl_easy_setopt(curl, CURLOPT_SSL_VERIFYPEER, 0L);
}
"#;
    assert_eq!(hits(PolyLang::Cpp, cpp_api, "CWE-79"), vec![6]);
    assert_eq!(hits(PolyLang::Cpp, cpp_api, "CWE-120"), vec![11]);
    assert_eq!(hits(PolyLang::Cpp, cpp_api, "CWE-134"), vec![12]);
    assert_eq!(hits(PolyLang::Cpp, cpp_api, "CWE-295"), vec![13]);

    let cpp_safe = r#"
std::string safe_read_file(const std::string& filename) {
    namespace fs = std::filesystem;
    fs::path base = fs::weakly_canonical("/var/app/data");
    fs::path target = fs::weakly_canonical(base / filename);
    if (target.string().rfind(base.string(), 0) != 0) {
        return "";
    }
    std::ifstream ifs(target);
    return "";
}
void safe_pg_query(pqxx::connection& pg, const std::string& code) {
    pqxx::work txn(pg);
    txn.exec_params("SELECT * FROM orders WHERE code = $1", code);
}
void safe_format(const std::string& s) {
    char buf[64];
    std::snprintf(buf, sizeof(buf), "%s", s.c_str());
    std::printf("%s\n", buf);
}
"#;
    for cwe in ["CWE-22", "CWE-89", "CWE-120", "CWE-134", "CWE-79"] {
        assert!(hits(PolyLang::Cpp, cpp_safe, cwe).is_empty(), "FP on {cwe}");
    }

    // 5. Zig: standalone pub fn TPs (system, shell child, openFile, sqlite3_exec, HTML allocPrint, SSRF, DefaultPrng) + safe_handlers TNs
    let zig_api = r#"
pub fn runSystemCmd(allocator: std.mem.Allocator, host: []const u8) !void {
    const cmd = try std.fmt.allocPrintZ(allocator, "ping -c 1 {s}", .{host});
    _ = std.c.system(cmd.ptr);
}
pub fn runShellChild(allocator: std.mem.Allocator, user_cmd: []const u8) !void {
    var child = std.process.Child.init(&.{ "/bin/sh", "-c", user_cmd }, allocator);
    _ = try child.spawnAndWait();
}
pub fn readUserFile(user_path: []const u8) !std.fs.File {
    return try std.fs.cwd().openFile(user_path, .{});
}
pub fn queryUserSql(allocator: std.mem.Allocator, db: ?*c.sqlite3, user_name: []const u8) !void {
    const sql = try std.fmt.allocPrintZ(allocator, "SELECT * FROM users WHERE name = '{s}'", .{user_name});
    _ = c.sqlite3_exec(db, sql.ptr, null, null, null);
}
pub fn renderHtmlXss(allocator: std.mem.Allocator, query: []const u8) ![]u8 {
    return try std.fmt.allocPrint(allocator, "<html><body><h1>Results: {s}</h1></body></html>", .{query});
}
pub fn fetchUserUrl(allocator: std.mem.Allocator, user_url: []const u8) !void {
    var client = std.http.Client{ .allocator = allocator };
    const uri = try std.Uri.parse(user_url);
    var req = try client.open(.GET, uri, .{});
    _ = req;
}
pub fn weakHashAndPrng(password: []const u8) [16]u8 {
    var out: [16]u8 = undefined;
    std.crypto.hash.Md5.hash(password, &out, .{});
    var prng = std.Random.DefaultPrng.init(12345);
    const token = prng.random().int(u64);
    out[0] ^= @truncate(token);
    return out;
}
"#;
    let zig_found: Vec<(u64, &'static str)> =
        crate::verifier::frameworks::zig::analyze_zig_framework_source(zig_api)
            .into_iter()
            .flat_map(|(_, a)| a.detected_sinks.into_iter().map(|s| (s.line, s.cwe)))
            .collect();
    assert_eq!(
        zig_found,
        vec![
            (4, "CWE-78"),
            (7, "CWE-78"),
            (11, "CWE-22"),
            (15, "CWE-89"),
            (18, "CWE-79"),
            (23, "CWE-918"),
            (28, "CWE-328"),
            (29, "CWE-338"),
        ]
    );

    let zig_safe = r#"
pub fn safeHashAndRandom(password: []const u8) [32]u8 {
    var out: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(password, &out, .{});
    var nonce: [16]u8 = undefined;
    std.crypto.random.bytes(&nonce);
    return out;
}
pub fn safeExecList(allocator: std.mem.Allocator, dir: []const u8) !void {
    var child = std.process.Child.init(&.{ "/bin/ls", "-la", dir }, allocator);
    _ = try child.spawnAndWait();
}
pub fn safeQueryUser(db: ?*c.sqlite3, username: [*:0]const u8) void {
    var stmt: ?*c.sqlite3_stmt = null;
    if (c.sqlite3_prepare_v2(db, "SELECT * FROM users WHERE name = ?", -1, &stmt, null) == c.SQLITE_OK) {
        _ = c.sqlite3_bind_text(stmt, 1, username, -1, null);
    }
}
"#;
    let zig_safe_found: Vec<(u64, &'static str)> =
        crate::verifier::frameworks::zig::analyze_zig_framework_source(zig_safe)
            .into_iter()
            .flat_map(|(_, a)| a.detected_sinks.into_iter().map(|s| (s.line, s.cwe)))
            .collect();
    assert!(zig_safe_found.is_empty(), "Zig safe FP: {zig_safe_found:?}");

    // 6. Svelte `$: cleanBio = DOMPurify.sanitize(...)` TN + Angular `@Input()` XSS TP
    let svelte_safe = r#"<script lang="ts">
    import DOMPurify from "dompurify";
    export let data: { query: string; bio: string };
    $: cleanBio = DOMPurify.sanitize(data.bio);
</script>
<main>
    <div>{@html cleanBio}</div>
</main>
"#;
    assert!(hits(PolyLang::Svelte, svelte_safe, "CWE-79").is_empty());

    let angular_tp = r#"
import { Component, Input } from "@angular/core";
import { DomSanitizer, SafeHtml } from "@angular/platform-browser";
@Component({ selector: "app-announcement", template: "<div [innerHTML]='trusted'></div>" })
export class AnnouncementComponent {
    @Input() rawBanner = "";
    trusted: SafeHtml = "";
    constructor(private sanitizer: DomSanitizer) {}
    ngOnInit() {
        this.trusted = this.sanitizer.bypassSecurityTrustHtml(this.rawBanner);
    }
}
"#;
    assert_eq!(hits(PolyLang::Tsx, angular_tp, "CWE-79"), vec![10]);
}

#[test]
fn rust_netguard_confine_join_lookups_char_filter_and_cfg_test() {
    let src = r#"
use axum::extract::{Path, Query, State};
use std::path::{Path as FsPath, PathBuf};
use tokio::process::Command;

pub struct Req { pub url: String, pub filename: String }

async fn safe_netguard_if_let(Query(req): Query<Req>, http: reqwest::Client) {
    let url = req.url;
    if let Err(_) = otto_netguard::check_url(&url).await {
        return;
    }
    let _ = http.get(&url).send().await;
}

async fn safe_netguard_pinned(Query(req): Query<Req>) -> Result<(), String> {
    let client = otto_netguard::pinned_client_builder_for(&req.url, false)
        .await
        .map_err(|e| e.to_string())?
        .build()
        .map_err(|e| e.to_string())?;
    let _ = client.post(&req.url).send().await;
    Ok(())
}

async fn unsafe_netguard_ignored(Query(req): Query<Req>, http: reqwest::Client) {
    let url = req.url;
    let _ = otto_netguard::check_url(&url).await;
    let _ = http.get(&url).send().await;
}

async fn safe_confine_join(Path(id): Path<String>, base: PathBuf) -> Result<(), String> {
    let full = otto_core::paths::confine_join(&base, &id)
        .ok_or_else(|| "bad".to_string())?;
    if let Some(parent) = full.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    let _ = tokio::fs::write(&full, b"ok").await;
    Ok(())
}

async fn safe_char_filter_stem(Query(req): Query<Req>, dir: PathBuf) {
    let stem: String = FsPath::new(&req.filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(60)
        .collect();
    let file = dir.join(format!("prefix-{stem}.png"));
    let _ = tokio::fs::write(&file, b"ok").await;
}

async fn unsafe_dot_stem_without_frame(Query(req): Query<Req>, dir: PathBuf) {
    let stem: String = req.filename
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    let file = dir.join(&stem);
    let _ = tokio::fs::write(&file, b"bad").await;
}

fn lookup_entry(store: &Store, id: &str) -> Option<Entry> {
    store.map.lock().ok().and_then(|m| m.get(id).cloned())
}

fn account_spec(account: &Account) -> Spec {
    Spec { program: account.program.clone() }
}

async fn safe_db_lookup_flows(Path(id): Path<String>, store: &Store, repo: &Repo) -> Result<(), String> {
    let entry = lookup_entry(store, &id).ok_or_else(|| "404".to_string())?;
    let _ = tokio::fs::remove_file(entry.dir.join("SUMMARY.md")).await;

    let account = repo.get(&id).await.map_err(|e| e.to_string())?;
    let spec = account_spec(&account);
    let _ = Command::new(&spec.program).output().await;

    let reports = repo.reset(&id).await.map_err(|e| e.to_string())?;
    for p in reports {
        let _ = tokio::fs::remove_file(&p).await;
    }

    let _row = repo.get_review(&id).await.map_err(|e| e.to_string())?;
    let _ = tokio::fs::read_to_string(PathBuf::from("/tmp").join(format!("rev-{id}.txt"))).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn helper_in_cfg_test(Path(p): Path<String>) {
        let _ = std::fs::read_to_string(&p);
    }
}
"#;
    // Only the genuinely vulnerable flows must fire:
    // - line 29: ignored netguard Result (CWE-918)
    // - line 61: dot-allowing stem joined directly without a literal frame (CWE-22)
    // All safe guards (netguard if-let-Err & ?, confine_join + parent, framed char-filter,
    // DB lookups + for-loop + helper + ?-gated repo.get_review, and #[cfg(test)]) must be silent.
    assert_eq!(hits(PolyLang::Rust, src, "CWE-918"), vec![29]);
    assert_eq!(hits(PolyLang::Rust, src, "CWE-22"), vec![61]);
    assert!(hits(PolyLang::Rust, src, "CWE-78").is_empty());

    // Regression: tuple Path<(Id, usize)> + safe_component.is_none(), Option.and_then(lookup)
    // joined with confine_join, and passing Some(dir.as_path()) into a helper.
    let rs_helpers = r#"
use axum::extract::{Json, Path, State};
use std::path::{Path as FsPath, PathBuf};

pub struct AssistReq { pub assist_id: Option<String> }

fn lookup(ctx: &Ctx, aid: &str) -> Option<Entry> {
    ctx.map.lock().ok().and_then(|m| m.get(aid).cloned())
}

async fn safe_resume_or_confine(State(ctx): State<Ctx>, Json(req): Json<AssistReq>) -> Result<(), String> {
    let resumed = req.assist_id.as_ref().and_then(|aid| lookup(&ctx, aid));
    let assist_id = match &resumed {
        Some(_) => req.assist_id.clone().ok_or_else(|| "x".to_string())?,
        None => new_id(),
    };
    let dir = match resumed.as_ref() {
        Some(r) => r.dir.clone(),
        None => otto_core::paths::confine_join(&ctx.data_dir, &assist_id)
            .ok_or_else(|| "bad".to_string())?,
    };
    let _ = tokio::fs::create_dir_all(&dir).await;
    let _ownership = match req.assist_id {
        Some(claim) => claim,
        None => "fresh".to_string(),
    };
    discard(&ctx, None).await;
    discard(&ctx, Some(dir.as_path())).await;
    Ok(())
}

async fn discard(_ctx: &Ctx, dir: Option<&FsPath>) {
    if let Some(d) = dir {
        let _ = tokio::fs::remove_dir_all(d).await;
    }
}

async fn safe_tuple_path(Path((review_id, index)): Path<(String, usize)>, State(ctx): State<Ctx>) -> Result<(), String> {
    if otto_core::paths::safe_component(&review_id).is_none() {
        return Err("404".to_string());
    }
    let _rev = ctx.reviews_store.get_review(&review_id).await.map_err(|e| e.to_string())?;
    let _ = tokio::fs::read_to_string(otto_review::session::prompt_path(&review_id, index)).await;
    Ok(())
}
"#;
    assert_eq!(
        hits(PolyLang::Rust, rs_helpers, "CWE-22"),
        Vec::<u64>::new()
    );
    assert_eq!(cross_hits(&[("src/h.rs", rs_helpers)]), vec![]);

    // Aliased Axum extractors (`use axum::extract::{Path as AxPath}`) taint handler params,
    // while aliased `std::path::Path as StdPath` stays clean, and `.canonicalize().map_err(...)?`
    // guarded by `if !inside || !c_target.starts_with(&c_base) { return Err(...); }` is safe.
    let rs_aliased = r#"
use axum::extract::{Path as AxPath};
use std::path::{Path, Path as StdPath, PathBuf};

pub async fn read_unsafe(AxPath(file): AxPath<String>) {
    let p = Path::new("/var/uploads").join(&file);
    let _ = std::fs::read_to_string(&p);
}

fn plugin_meta_for(rec: &PluginRecord) -> CachedMeta {
    CachedMeta { canon_ui_dir: Some((PathBuf::from(&rec.source), true)) }
}

pub async fn read_canonical_guarded(AxPath(p): AxPath<AssetPath>, ctx: Ctx) -> Result<(), String> {
    let rec = match ctx.plugins.repo().get(&p.slug).await {
        Ok(Some(r)) => r,
        _ => return Err("404".to_string()),
    };
    let rel = p.path;
    let _ = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let (c_base, inside) = plugin_meta_for(&rec)
            .canon_ui_dir
            .ok_or("missing")?;
        let c_target = c_base
            .join(&rel)
            .canonicalize()
            .map_err(|_| "not_found".to_string())?;
        if !inside || !c_target.starts_with(&c_base) {
            return Err("forbidden".to_string());
        }
        let _ = std::fs::metadata(&c_target).map_err(|_| "not_found".to_string())?;
        Ok(())
    }).await;
    Ok(())
}

pub fn read_std_helper(p: &StdPath) {
    let _ = std::fs::read_to_string(p);
}
"#;
    assert_eq!(hits(PolyLang::Rust, rs_aliased, "CWE-22"), vec![7]);
}

#[test]
fn rust_path_confinement_helpers_hex_find_and_short_circuit_zero_fps_and_real_tp_survives() {
    let rs_http = r#"
use axum::Json;
use std::path::{Path, PathBuf};

pub async fn safe_find_and_borrow(Json(req): Json<Req>, canon_root: PathBuf, extra_roots: Vec<PathBuf>) -> Result<(), String> {
    let candidate = canon_root.join(&req.path);
    let resolved_path = std::fs::canonicalize(&candidate)
        .ok()
        .or_else(|| crate::paths::canonicalize_prospective(&candidate))
        .ok_or_else(|| "bad".to_string())?;
    let _matched_root = std::iter::once(&canon_root)
        .chain(extra_roots.iter())
        .find(|r| resolved_path.starts_with(r))
        .ok_or_else(|| "forbidden".to_string())?;
    if resolved_path.is_dir() {
        let _ = inspect(&resolved_path);
    }
    let _ = std::fs::read(&resolved_path);
    Ok(())
}

fn inspect(_p: &Path) {}

async fn generate_config(data_dir: &Path, alias: &str, id: &str) -> Result<PathBuf, String> {
    let path = data_dir.join(format!("{id}.yaml"));
    let res = async {
        let _ = alias;
        Ok::<(), String>(())
    }.await;
    if let Err(e) = res {
        return Err(e);
    }
    Ok(path)
}

pub async fn safe_async_helper(Json(req): Json<Req>, data_dir: PathBuf) -> Result<(), String> {
    let id = new_id();
    let path = generate_config(&data_dir, &req.alias, &id).await?;
    let _ = tokio::fs::remove_file(&path).await;
    Ok(())
}

pub async fn safe_short_circuit_same_file(Json(req): Json<Req>) -> Result<(), String> {
    let source = req.source.trim();
    if local_builtin_manifest(source).is_some()
        && !tokio::fs::try_exists(Path::new(source)).await.unwrap_or(false)
    {
        return Ok(());
    }
    Ok(())
}

fn local_builtin_manifest(slug: &str) -> Option<&'static str> {
    let raw = match slug {
        "alpha" => "{}",
        "beta" => "{}",
        _ => return None,
    };
    Some(raw)
}

pub async fn safe_short_circuit_cross_file(Json(req): Json<Req>) -> Result<(), String> {
    crate::plugins::install_plugin_checked(&req.source).await
}

pub async fn safe_profile_call(Json(req): Json<Req>, data_dir: PathBuf) -> Result<(), String> {
    let dir = crate::pprof::profile_dir(&data_dir, &req.target);
    crate::pprof::delete_profile(&dir, &req.id)?;
    Ok(())
}

pub async fn safe_super_resolve_call(Json(req): Json<Req>, root: PathBuf) -> Result<(), String> {
    crate::scratches::mockups::open_mockup(&root, &req.path)?;
    Ok(())
}

pub async fn unsafe_real_traversal(Json(req): Json<Req>) -> Result<(), String> {
    let p = Path::new("/srv/uploads").join(&req.file);
    let _ = std::fs::read_to_string(&p);
    Ok(())
}
"#;

    let rs_catalog = r#"
pub fn builtin_manifest(slug: &str) -> Option<&'static str> {
    let raw = match slug {
        "alpha" => "{}",
        "beta" => "{}",
        _ => return None,
    };
    Some(raw)
}
"#;

    let rs_pprof = r#"
use std::path::{Path, PathBuf};

pub fn profile_dir(data_dir: &Path, target: &str) -> PathBuf {
    let key = hex::encode(Sha256::digest(target.as_bytes()));
    data_dir.join("profiles").join(&key[..16])
}

fn valid_id(id: &str) -> Result<&str, String> {
    if !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric()) {
        Ok(id)
    } else {
        Err("bad".into())
    }
}

pub fn delete_profile(dir: &Path, id: &str) -> Result<(), String> {
    let id = valid_id(id)?;
    let _ = std::fs::remove_file(dir.join(format!("{id}.json")));
    Ok(())
}
"#;

    let rs_scratches = r#"
use std::path::{Component, Path, PathBuf};

pub fn resolve(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel_path = Path::new(rel.trim());
    if rel.trim().is_empty() || !rel_path.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err("bad".into());
    }
    let canon_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let full = crate::paths::canonicalize_prospective(&canon_root.join(rel_path))
        .filter(|p| p.starts_with(&canon_root) && p != &canon_root)
        .ok_or_else(|| "escape".to_string())?;
    Ok(full)
}
"#;

    let rs_mockups = r#"
use std::path::Path;

pub fn open_mockup(root: &Path, path: &str) -> Result<(), String> {
    let full = super::resolve(root, path)?;
    let _ = std::fs::File::open(full);
    Ok(())
}
"#;

    let rs_plugins = r#"
use std::path::Path;

pub async fn install_plugin_checked(raw_source: &str) -> Result<(), String> {
    let source = raw_source.trim();
    if crate::catalog::builtin_manifest(source).is_some()
        && !tokio::fs::try_exists(Path::new(source)).await.unwrap_or(false)
    {
        return Ok(());
    }
    Ok(())
}
"#;

    // Single-file check: ONLY the genuinely vulnerable `unsafe_real_traversal` fires (line 79).
    assert_eq!(hits(PolyLang::Rust, rs_http, "CWE-22"), vec![79]);
    // Cross-file check: ZERO FPs across catalog, plugins, pprof, scratches/mockups.
    let x = cross_hits(&[
        ("src/http.rs", rs_http),
        ("src/catalog.rs", rs_catalog),
        ("src/plugins.rs", rs_plugins),
        ("src/pprof.rs", rs_pprof),
        ("src/scratches.rs", rs_scratches),
        ("src/scratches/mockups.rs", rs_mockups),
    ]);
    assert_eq!(x, vec![]);
}

#[test]
fn rust_match_guard_does_not_poison_safe_path_and_src_target_module_not_excluded() {
    let rs_match_guard = r#"
use std::path::PathBuf;
struct Req { path: String, content: Option<String> }

pub async fn safe_snapshot(Json(req): Json<Req>, canon_root: PathBuf, extra_roots: Vec<PathBuf>) -> Result<Vec<u8>, String> {
    let target = canon_root.join(req.path.trim());
    let resolved_path = std::fs::canonicalize(&target)
        .ok()
        .or_else(|| canonicalize_prospective(&target))
        .ok_or_else(|| "invalid".to_string())?;
    let _matched = std::iter::once(&canon_root)
        .chain(extra_roots.iter())
        .find(|r| resolved_path.starts_with(r))
        .ok_or_else(|| "escape".to_string())?;
    let bytes = match req.content {
        Some(buf) => buf.into_bytes(),
        None if resolved_path.is_file() => std::fs::read(&resolved_path).unwrap_or_default(),
        None => Vec::new(),
    };
    Ok(bytes)
}

pub async fn unsafe_snapshot(Json(req): Json<Req>, canon_root: PathBuf) -> Result<Vec<u8>, String> {
    let unguarded_path = canon_root.join(req.path.trim());
    let bytes = match req.content {
        Some(buf) => buf.into_bytes(),
        None if unguarded_path.is_file() => std::fs::read(&unguarded_path).unwrap_or_default(),
        None => Vec::new(),
    };
    Ok(bytes)
}
"#;
    // Only `unsafe_snapshot` (line 27) fires; `safe_snapshot` (line 17) is clean despite the match guard!
    assert_eq!(hits(PolyLang::Rust, rs_match_guard, "CWE-22"), vec![27]);

    // `src/target/` source modules must NOT be excluded, while top-level/crate build `target/` dirs stay excluded.
    let tmp = tempfile::tempdir().unwrap();
    let src_target = tmp.path().join("src").join("target");
    std::fs::create_dir_all(&src_target).unwrap();
    assert!(!crate::engine::is_base_excluded_dir(&src_target, "target"));
    assert!(!crate::engine::path_has_base_excluded_dir(
        std::path::Path::new("src/target/path_resolve.rs")
    ));

    let build_target = tmp.path().join("target");
    std::fs::create_dir_all(&build_target).unwrap();
    assert!(crate::engine::is_base_excluded_dir(&build_target, "target"));
    assert!(crate::engine::path_has_base_excluded_dir(
        std::path::Path::new("target/debug/main.rs")
    ));
    assert!(crate::engine::path_has_base_excluded_dir(
        std::path::Path::new("crates/foo/target/debug/main.rs")
    ));
}
