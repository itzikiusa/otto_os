//! Source that nests without end, or that leads back to itself, must end in
//! "unknown". A stack that overflows takes the whole program down.

use std::time::Instant;

use crate::{read_repo, ReadOptions, RepoApi};

const DEEP: usize = 20_000;

/// A program with a plain route and one that has the strange code in it: "@T"
/// stands for a type, "@E" for a value and "@S" for statements.
struct Sample {
    file: &'static str,
    code: &'static str,
    /// Opens and closes a type inside a type.
    types: (&'static str, &'static str, &'static str),
    /// A function in the argument of a call.
    lambda: (&'static str, &'static str),
    /// One statement inside another one, and one after an "else".
    inner: (&'static str, &'static str),
    other: &'static str,
}

const SAMPLES: &[Sample] = &[
    Sample {
        file: "src/main.rs",
        code: r#"
use axum::{routing::get, Json, Router};
#[derive(serde::Serialize)] struct Far { next: @T }
fn app() -> Router { Router::new().route("/plain", get(plain)).route("/deep", get(deep)) }
async fn plain() -> String { String::new() }
async fn deep() -> Json<Far> { @S let a = @E; Json(a) }
async fn other() -> Json<Far> { Json(@E) }
"#,
        types: ("Vec<", "u8", ">"),
        lambda: ("f(|x| ", ")"),
        inner: ("if a { ", " }"),
        other: "if a { b(); } else ",
    },
    Sample {
        file: "src/main.cpp",
        code: r#"
#include <crow.h>
struct Far { @T next; };
int main() {
  crow::SimpleApp app;
  CROW_ROUTE(app, "/plain")([] { return "x"; });
  CROW_ROUTE(app, "/deep")([](const crow::request& req) { @S auto a = @E; return a; });
  app.run();
}
"#,
        types: ("std::vector<", "int", ">"),
        lambda: ("f([](int x) { return ", "; })"),
        inner: ("if (a) { ", " }"),
        other: "if (a) { b(); } else ",
    },
    Sample {
        file: "Sources/App/routes.swift",
        code: r#"
import Vapor
struct Far: Content { var next: @T }
func routes(_ app: Application) throws {
    app.get("plain") { req in "x" }
    app.get("deep") { req -> Far in
        @S
        let a = @E
        return a
    }
}
"#,
        types: ("Array<", "Int", ">"),
        lambda: ("f({ x in ", " })"),
        inner: ("if a { ", " }"),
        other: "if a { b() } else ",
    },
    Sample {
        file: "lib/server.dart",
        code: r#"
import 'package:shelf_router/shelf_router.dart';
class Far { final @T next; Far(this.next); Map<String, dynamic> toJson() => {'next': next}; }
void main() {
  final app = Router();
  app.get('/plain', (Request request) => Response.ok('x'));
  app.get('/deep', (Request request) { @S var a = @E; return Response.ok(jsonEncode(a)); });
}
"#,
        types: ("List<", "int", ">"),
        lambda: ("f((x) => ", ")"),
        inner: ("if (a) { ", " }"),
        other: "if (a) { b(); } else ",
    },
    Sample {
        file: "src/main.zig",
        code: r#"
const httpz = @import("httpz");
const Far = struct { next: @T };
pub fn main() !void {
    var server = try httpz.Server(void).init(allocator, .{}, {});
    var router = try server.router(.{});
    router.get("/plain", plain, .{});
    router.get("/deep", deep, .{});
}
fn plain(req: *httpz.Request, res: *httpz.Response) !void { res.body = "x"; }
fn deep(req: *httpz.Request, res: *httpz.Response) !void { @S const a = @E; try res.json(a, .{}); }
"#,
        types: ("List(", "u8", ")"),
        lambda: ("f(struct { fn g() u8 { return ", "; } }.g)"),
        inner: ("if (a) { ", " }"),
        other: "if (a) { b(); } else ",
    },
    Sample {
        file: "routes/web.php",
        code: r#"<?php
use Illuminate\Support\Facades\Route;
/** @property @T $next */
class Far { public function __construct(public mixed $next) {} }
Route::get('/plain', fn () => 'x');
Route::get('/deep', function (Request $request) { @S $a = @E; return response()->json(['a' => $a]); });
"#,
        types: ("array<", "int", ">"),
        lambda: ("f(function ($x) { return ", "; })"),
        inner: ("if ($a) { ", " }"),
        other: "if ($a) { b(); } else ",
    },
    Sample {
        file: "app.rb",
        code: r#"
require 'sinatra'
get '/plain' do
  'x'
end
get '/deep' do
  @S
  a = @E
  json(a: a)
end
"#,
        types: ("Array[", "Integer", "]"),
        lambda: ("f { |x| ", " }"),
        inner: ("if a then ", " end"),
        other: "",
    },
];

fn read(files: &[(&str, &str)]) -> RepoApi {
    let dir = tempfile::tempdir().expect("temp folder");
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    read_repo(dir.path(), &ReadOptions::default()).expect("it is a folder")
}

fn all(kind: &str, fill: impl Fn(&Sample) -> [String; 3]) {
    let only = std::env::var("ONLY").unwrap_or_default();
    for s in SAMPLES.iter().filter(|s| s.file.ends_with(&only)) {
        let [ty, value, stmts] = fill(s);
        let code = s.code.replace("@T", &ty).replace("@E", &value).replace("@S", &stmts);
        eprintln!("{kind} {}", s.file);
        let start = Instant::now();
        let api = read(&[(s.file, &code)]);
        assert!(api.spec["paths"].get("/plain").is_some(), "{kind} in {}: {}", s.file, api.spec["paths"]);
        eprintln!("   {} ms, {} looks", start.elapsed().as_millis(), api.needs_look.len());
    }
}

fn nested(open: &str, core: &str, close: &str) -> String {
    format!("{}{core}{}", open.repeat(DEEP), close.repeat(DEEP))
}

fn value(kind: &str, make: impl Fn(&Sample) -> String) {
    all(kind, |s| [s.types.1.to_owned(), make(s), String::new()]);
}

fn statements(kind: &str, make: impl Fn(&Sample) -> String) {
    all(kind, |s| [s.types.1.to_owned(), "1".to_owned(), make(s)]);
}

#[test]
fn groups() {
    value("groups", |_| nested("(", "1", ")"));
}
#[test]
fn lists() {
    value("lists", |_| nested("[", "1", "]"));
}
#[test]
fn sums() {
    value("sums", |_| nested("1 + ", "1", ""));
}
#[test]
fn texts() {
    value("texts", |s| nested(if s.file.ends_with("php") { "'a' . " } else { "\"a\" + " }, "\"b\"", ""));
}
#[test]
fn signs() {
    value("signs", |_| nested("!", "a", ""));
}
#[test]
fn minus() {
    value("minus", |_| nested("- ", "1", ""));
}
#[test]
fn choices() {
    value("choices", |_| nested("a ? 1 : ", "2", ""));
}
#[test]
fn defaults() {
    value("defaults", |_| nested("a ?? ", "2", ""));
}
#[test]
fn sets() {
    value("sets", |_| nested("a = ", "2", ""));
}
#[test]
fn chains() {
    value("chains", |s| nested("", "a", if s.file.ends_with("php") { "->b()" } else { ".b()" }));
}
#[test]
fn members() {
    value("members", |s| nested("", "a", if s.file.ends_with("php") { "->b" } else { ".b" }));
}
#[test]
fn indexes() {
    value("indexes", |_| nested("", "a", "[0]"));
}
#[test]
fn calls() {
    value("calls", |_| nested("f(", "1", ")"));
}
#[test]
fn lambdas() {
    value("lambdas", |s| nested(s.lambda.0, "1", s.lambda.1));
}
#[test]
fn types() {
    all("types", |s| [nested(s.types.0, s.types.1, s.types.2), "1".to_owned(), String::new()]);
}
#[test]
fn blocks() {
    statements("blocks", |s| nested(s.inner.0, "b();", s.inner.1));
}
#[test]
fn braces() {
    statements("braces", |_| nested("{ ", "b();", " }"));
}
#[test]
fn elses() {
    statements("elses", |s| nested(s.other, "{ }", ""));
}
#[test]
fn unclosed() {
    statements("unclosed", |_| nested("({[", "", ""));
}
