//! Source that nests without end, or that leads back to itself, must end in
//! "unknown". A stack that overflows takes the whole program down.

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
    for s in SAMPLES {
        let [ty, value, stmts] = fill(s);
        let code = s
            .code
            .replace("@T", &ty)
            .replace("@E", &value)
            .replace("@S", &stmts);
        let api = read(&[(s.file, &code)]);
        assert!(
            api.spec["paths"].get("/plain").is_some(),
            "{kind} in {}: {}",
            s.file,
            api.spec["paths"]
        );
        // Not every language has all of these forms, and a type that is cut
        // is written as unknown where it stands.
        let form = !matches!(
            (kind, s.file.rsplit('.').next()),
            ("types" | "names", _)
                | ("choices" | "defaults", Some("rs" | "zig"))
                | ("defaults" | "elses", Some("rb"))
        );
        assert!(
            !form || !api.needs_look.is_empty(),
            "{kind} in {}: nothing is said",
            s.file
        );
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
    value("texts", |s| {
        nested(
            if s.file.ends_with("php") {
                "'a' . "
            } else {
                "\"a\" + "
            },
            "\"b\"",
            "",
        )
    });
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
    value("chains", |s| {
        nested(
            "",
            "a",
            if s.file.ends_with("php") {
                "->b()"
            } else {
                ".b()"
            },
        )
    });
}
#[test]
fn members() {
    value("members", |s| {
        nested("", "a", if s.file.ends_with("php") { "->b" } else { ".b" })
    });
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
    all("types", |s| {
        [
            nested(s.types.0, s.types.1, s.types.2),
            "1".to_owned(),
            String::new(),
        ]
    });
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

/// `let a = String(a);`: a variable that is made of itself.
#[test]
fn names() {
    let forms = [
        "String(a)",
        "string(a)",
        "a.b()",
        "a.b",
        "a[0]",
        "[a, a]",
        "a + a",
        "a ? a : a",
        "a ?? a",
        "a orelse a",
        "a || a",
        "f(a)",
        "Err(a)",
        "Some(a)",
        "Json(a)",
        "Future.value(a)",
        "&a",
        "a.toJson()",
        "a.to_json",
        "JSON.generate(a)",
        "json_encode(a)",
        "(string) a",
        "try a",
        "a.map { a }",
        "std::string(a)",
        "await a",
        "a as A",
    ];
    for form in forms {
        value("names", |s| {
            let own = if s.file.ends_with("php") { "$a" } else { "a" };
            let mut out = String::new();
            for word in form.split_inclusive(|c: char| !c.is_alphanumeric()) {
                let plain = word.trim_end_matches(|c: char| !c.is_alphanumeric());
                out += if plain == "a" { own } else { plain };
                out += &word[plain.len()..];
            }
            out
        });
    }
}

/// Every file asks for its routes again under another path, so only the start
/// of them can be known.
fn circle(files: &[(&str, &str)]) {
    let api = read(files);
    let paths = api.spec["paths"].as_object().unwrap();
    let found = paths.keys().any(|p| p.ends_with("/plain"));
    assert!(found, "{}: {}", files[0].0, api.spec["paths"]);
}

#[test]
fn circles_in_rust() {
    circle(&[(
        "src/main.rs",
        r#"
use axum::{routing::get, Json, Router};
#[derive(serde::Serialize)] struct Hen { egg: Option<Box<Egg>>, all: Vec<Hen> }
#[derive(serde::Serialize)] struct Egg { hen: Box<Hen> }
#[derive(serde::Serialize)] struct Grow<T> { next: Option<Box<Grow<Vec<T>>>>, #[serde(flatten)] own: Box<Grow<(T, T)>> }
type One = Two; type Two = One;
const LEFT: &str = RIGHT; const RIGHT: &str = LEFT;
trait Up: Down {} trait Down: Up {}
fn app() -> Router { Router::new().route("/plain", get(plain)).nest("/a", left()).nest("/self", app()).route(LEFT, get(plain)).route("/odd", post(odd)) }
#[derive(FromRequest)] #[from_request(state(S))] struct Own { own: Option<Own>, other: Two }
async fn odd(a: One, b: Own, c: Hen) -> Result<One, Two> { Err(One::Gone) }
fn left() -> Router { Router::new().route("/l", get(hen)).nest("/b", right()) }
fn right() -> Router { let r = Router::new().route("/r", get(grow)); r.merge(left()).nest("/again", r) }
async fn plain() -> String { tick() }
fn tick() -> String { tock() }
fn tock() -> String { tick() }
async fn hen() -> Json<Hen> { let a = a; let b = c; let c = b; send(b) }
fn send(x: Hen) -> Json<Hen> { return send(x) }
async fn grow() -> Json<Grow<One>> { todo!() }
async fn main() { axum::serve(l, app()).await }
"#,
    )]);
}

#[test]
fn circles_in_cpp() {
    circle(&[(
        "src/main.cpp",
        r#"
#include <crow.h>
#include "main.cpp"
#define LEFT RIGHT
#define RIGHT LEFT
struct Egg; struct Hen : Egg { Egg* egg; std::vector<Hen> all; }; struct Egg : Hen { Hen hen; };
template <class T> struct Grow { Grow<std::vector<T>>* next; };
using One = Two; using Two = One;
const std::string a = b; const std::string b = a;
crow::json::wvalue tick(int n) { return tock(n); }
crow::json::wvalue tock(int n) { crow::json::wvalue v; v["in"] = tick(n); v["self"] = v; return v; }
void left(crow::SimpleApp& app) { CROW_ROUTE(app, "/l")([] { return tick(1); }); right(app); }
void right(crow::SimpleApp& app) { CROW_ROUTE(app, RIGHT)([] { return tick(1); }); left(app); }
int main() {
  crow::SimpleApp app;
  crow::Blueprint bp("bp");
  CROW_BP_ROUTE(bp, "/x")([] { return tock(2); });
  bp.register_blueprint(bp);
  app.register_blueprint(bp);
  CROW_ROUTE(app, "/plain")([] { return "x"; });
  left(app);
  app.run();
}
"#,
    )]);
}

#[test]
fn circles_in_swift() {
    circle(&[(
        "Sources/App/routes.swift",
        r#"
import Vapor
final class Hen: Egg, Content { var egg: Egg; var all: [Hen] }
class Egg: Hen, Content { var hen: Hen }
struct Grow<T>: Content { var next: [Grow<[T]>] }
typealias One = Two
typealias Two = One
let left = right
let right = left
struct Left: RouteCollection { func boot(routes: RoutesBuilder) throws { routes.get("l") { req in tick() }; try routes.grouped("a").register(collection: Right()) } }
struct Right: RouteCollection { func boot(routes: RoutesBuilder) throws { routes.get("r") { req -> Hen in tock() }; try routes.grouped("b").register(collection: Left()) } }
func tick() -> Hen { return tock() }
func tock() -> Hen { return tick() }
func routes(_ app: Application) throws {
    app.get("plain") { req in "x" }
    app.get("grow") { req -> Grow<One> in let a = a; return a }
    try app.register(collection: Left())
    try routes(app)
}
"#,
    )]);
}

#[test]
fn circles_in_dart() {
    circle(&[
        (
            "lib/server.dart",
            r#"
import 'package:shelf_router/shelf_router.dart';
import 'other.dart';
class Hen extends Egg { Egg? egg; List<Hen> all; Map<String, dynamic> toJson() => {'egg': egg, 'all': all.map((h) => h.toJson()).toList(), 'me': toJson()}; }
class Grow<T> { Grow<List<T>>? next; Map<String, dynamic> toJson() => {'next': next}; }
typedef One = Two; typedef Two = One;
const left = right; const right = left;
Router tick() { final r = Router(); r.get('/t', (Request q) => Response.ok(jsonEncode(Hen()))); r.mount('/k/', tock()); r.mount('/me/', r); return r; }
void main() {
  final app = Router();
  app.get('/plain', (Request request) => Response.ok('x'));
  app.get('/grow', (Request request) { var a = a; return Response.ok(jsonEncode(Grow<One>())); });
  app.get(left, (Request request) => Response.ok(say()));
  app.mount('/a/', tick());
}
String say() => shout(); String shout() => say();
"#,
        ),
        (
            "lib/other.dart",
            r#"
import 'package:shelf_router/shelf_router.dart';
import 'server.dart';
export 'server.dart';
class Egg extends Hen { Hen hen; Map<String, dynamic> toJson() => {'hen': hen}; }
Router tock() { final r = Router(); r.mount('/t/', tick()); return r; }
"#,
        ),
    ]);
}

#[test]
fn circles_in_zig() {
    circle(&[
        (
            "src/main.zig",
            r#"
const httpz = @import("httpz");
const other = @import("other.zig");
pub const Hen = struct { egg: ?*other.Egg, all: []Hen };
fn Grow(comptime T: type) type { return struct { next: ?*Grow([]T), v: T }; }
const One = Two; const Two = One;
pub const left = other.right;
pub fn main() !void {
    var server = try httpz.Server(void).init(allocator, .{}, {});
    var router = try server.router(.{});
    router.get("/plain", plain, .{});
    router.get(left, grow, .{});
    var group = router.group("/a", .{});
    group.get("/x", grow, .{});
    add(router);
}
pub fn add(router: anytype) void { router.get("/t", hen, .{}); other.add(router); }
fn plain(req: *httpz.Request, res: *httpz.Response) !void { res.body = tick(); }
fn hen(req: *httpz.Request, res: *httpz.Response) !void { var h: Hen = undefined; try res.json(h, .{}); }
fn grow(req: *httpz.Request, res: *httpz.Response) !void { var a: Grow(One) = a; try res.json(.{ .a = a }, .{}); return grow(req, res); }
fn tick() []const u8 { return tock(); }
fn tock() []const u8 { return tick(); }
"#,
        ),
        (
            "src/other.zig",
            r#"
const main = @import("main.zig");
pub const Egg = struct { hen: main.Hen };
pub const right = main.left;
pub fn add(router: anytype) void { main.add(router.group("/more", .{})); }
"#,
        ),
    ]);
}

#[test]
fn circles_in_laravel() {
    circle(&[
        (
            "routes/web.php",
            r#"<?php
use Illuminate\Support\Facades\Route;
Route::get('/plain', fn () => 'x');
Route::get('/hen', [HenController::class, 'show']);
Route::prefix('a')->group(base_path('routes/more.php'));
require __DIR__.'/more.php';
"#,
        ),
        (
            "routes/more.php",
            r#"<?php
use Illuminate\Support\Facades\Route;
Route::get('/more', [HenController::class, 'more']);
Route::prefix('b')->group(base_path('routes/web.php'));
require 'web.php';
"#,
        ),
        (
            "app/HenController.php",
            r#"<?php
class Hen extends Egg { const A = self::B; const B = self::A; use Runs; public ?Egg $egg; public Hen $me;
    public function toArray(): array { return ['egg' => $this->egg->toArray(), 'me' => $this->toArray()]; } }
class Egg extends Hen { public Hen $hen; public function jsonSerialize(): array { return $this->jsonSerialize(); } }
trait Runs { use Walks; } trait Walks { use Runs; }
class HenResource extends JsonResource { public function toArray($r) { return ['next' => new HenResource($this->next), 'all' => HenResource::collection($this->all)]; } }
class HenController extends HenController {
    public function show(HenRequest $r) { $a = $a; $b = $c; $c = $b; return $this->tick(['a' => $a, 'b' => $b, 'k' => Hen::A]); }
    private function tick($x) { return $this->tock($x); }
    private function tock($x) { return $this->tick([$x]); }
    public function more() { return new HenResource(new Hen()); }
}
class HenRequest extends HenRequest { public function rules() { return array_merge($this->rules(), parent::rules()); } }
"#,
        ),
    ]);
}

#[test]
fn circles_in_symfony() {
    circle(&[
        (
            "src/Controller/PlainController.php",
            r#"<?php
use Symfony\Component\Routing\Attribute\Route;
class PlainController extends AbstractController {
    #[Route('/plain')] public function plain(): Response { return $this->render('x'); }
    #[Route('/hen')] public function hen(#[MapRequestPayload] Hen $hen): JsonResponse { return $this->json($hen); }
}
/** @method static Hen me() */
class Hen { public ?Hen $hen; /** @var array<string, Hen> */ public array $all; public function getMe(): Hen { return $this->getMe(); } }
"#,
        ),
        ("config/routes.yaml", "a:\n  resource: routes/more.yaml\n  prefix: /a\nb:\n  resource: ../src/Controller/\n  type: attribute\n"),
        ("config/routes/more.yaml", "a:\n  resource: ../routes.yaml\n  prefix: /b\nself:\n  resource: more.yaml\n  prefix: /c\n"),
    ]);
}

#[test]
fn circles_in_sinatra_and_grape() {
    circle(&[
        (
            "app.rb",
            r#"
require 'sinatra/base'
require_relative 'more'
LEFT = RIGHT
RIGHT = LEFT
class Hen < Egg
  include Hen
  def to_h; { egg: egg.to_h, me: to_h }; end
end
class App < Sinatra::Base
  helpers More
  use App
  register App
  get('/plain') { 'x' }
  get('/hen') { a = a; b = c; c = b; json(tick(a: b)) }
  get(LEFT) { tock }
  def tick(x) = tock(x)
  def tock(x) = tick([x])
end
"#,
        ),
        (
            "more.rb",
            r#"
require_relative 'app'
class Egg < Hen; def to_h; { hen: hen.to_h }; end; end
module More; include More; def self.registered(app); app.register More; end; end
class Up < Shape
  expose :up
end
class Shape < Up
  expose :next, using: Shape
  expose :all, using: 'Shape'
end
class Api < Grape::API
  mount Api => '/again'
  mount Other
  get('/x') { present x, with: Shape }
end
class Other < Grape::API
  mount Api => '/other'
  get('/y') { 1 }
end
"#,
        ),
    ]);
}

#[test]
fn circles_in_rails() {
    circle(&[
        (
            "config/routes.rb",
            r#"
Rails.application.routes.draw do
  get '/plain', to: 'hens#show'
  concern(:left) { concerns :right }
  concern(:right) { concerns :left; resources :eggs, concerns: :left }
  resources :hens, concerns: %i[left right]
  draw :more
  mount Barn::Engine => '/barn'
end
"#,
        ),
        ("config/routes/more.rb", "draw :more\nscope('/m') { draw :more }\nget '/more', to: 'hens#index'\n"),
        ("config/engine.rb", "module Barn\n  class Engine < Rails::Engine; end\nend\nBarn::Engine.routes.draw do\n  mount Barn::Engine => '/again'\n  get '/in', to: 'hens#index'\nend\n"),
        (
            "app/controllers/hens_controller.rb",
            r#"
class HensController < HensController
  include Loud
  before_action :check
  def show; render json: { a: tick(params[:a]) }; end
  def index; show; index; render json: HenSerializer.new(@hen); end
  private
  def check; check; end
  def tick(x) = tock(x)
  def tock(x) = tick([x])
end
module Loud; include Loud; end
class HenSerializer; attributes :id; has_many :hens, serializer: HenSerializer; def as_json; as_json.merge(a: as_json); end; end
"#,
        ),
        ("db/schema.rb", "ActiveRecord::Schema.define do\n  create_table 'hens' do |t|\n    t.string 'name'\n  end\nend\n"),
        ("app/models/hen.rb", "class Hen < Hen\n  has_many :hens\n  belongs_to :hen\nend\n"),
    ]);
}
