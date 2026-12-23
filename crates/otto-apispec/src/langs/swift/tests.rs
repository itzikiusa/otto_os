//! One small invented program per framework.

use super::items::add_file;
use super::read_program;
use crate::langs::tokens::check::{answer, fields, mime, needs, op, params, routes, statuses};
use crate::langs::tokens::syn::Program;
use crate::langs::Found;
use crate::model::{Auth, Request, Scheme};

fn read(files: &[(&str, &str)]) -> Found {
    let mut p = Program::default();
    for (rel, text) in files {
        add_file(&mut p, rel, text);
    }
    read_program(&p)
}

#[test]
fn vapor_across_files() {
    let found = read(&[
        (
            "Sources/App/routes.swift",
            r#"
import Vapor
func routes(_ app: Application) throws {
    app.get { req async in "It works!" }
    app.get("hello", ":name") { req -> String in
        let name = req.parameters.get("name")!
        return "Hello, \(name)"
    }
    app.on(.PATCH, "raw", body: .stream) { req -> HTTPStatus in
        guard req.headers.first(name: "X-Trace") != nil else { throw Abort(.badRequest) }
        return .noContent
    }
    let api = app.grouped("api", "v1")
    try api.register(collection: TodoController())
    app.webSocket("echo") { req, ws in }
    app.group("open") { open in
        open.get("files", "**", use: files)
    }
}
@Sendable func files(req: Request) async throws -> Response { req.fileio.streamFile(at: "x") }
"#,
        ),
        (
            "Sources/App/TodoController.swift",
            r#"
import Vapor
struct TodoController: RouteCollection {
    func boot(routes: RoutesBuilder) throws {
        let todos = routes.grouped("todos")
        todos.get(use: self.index)
        let safe = todos.grouped(UserToken.authenticator(), User.guardMiddleware())
        safe.post(use: create)
        safe.group(":todoID") { todo in
            todo.delete(use: self.delete)
        }
    }
    /// All of them.
    @Sendable func index(req: Request) async throws -> [Todo] {
        let page: Int? = req.query["page"]
        let filter = try req.query.decode(Filter.self)
        return try await Todo.query(on: req.db).all()
    }
    @Sendable func create(req: Request) async throws -> Response {
        let input = try req.content.decode(NewTodo.self)
        let todo = Todo(title: input.title)
        return try await todo.encodeResponse(status: .created, for: req)
    }
    @Sendable func delete(req: Request) async throws -> HTTPStatus {
        guard let todo = try await Todo.find(req.parameters.get("todoID"), on: req.db) else {
            throw Abort(.notFound)
        }
        return .noContent
    }
}
struct Filter: Content { var term: String?; var limit: Int }
struct NewTodo: Content { let title: String }
final class Todo: Model, Content {
    static let schema = "todos"
    @ID(key: .id) var id: UUID?
    @Field(key: "title") var title: String
    init() {}
    init(title: String) { self.title = title }
}
final class User: Model { }
final class UserToken: Model, ModelTokenAuthenticatable { }
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /api/v1/todos/{todoID}",
            "GET /",
            "GET /api/v1/todos",
            "GET /echo",
            "GET /hello/{name}",
            "GET /open/files/*",
            "PATCH /raw",
            "POST /api/v1/todos",
        ]
    );
    let index = op(&found, "GET", "/api/v1/todos");
    assert_eq!(params(index), ["query:limit", "query:page?", "query:term?"]);
    assert_eq!(answer(&found, index, 200), ["id", "title"]);
    assert_eq!(index.summary.as_deref(), Some("All of them"));
    assert!(matches!(index.auth, Auth::None));
    let create = op(&found, "POST", "/api/v1/todos");
    assert_eq!(mime(create), "application/json");
    assert_eq!(fields(&found, create), ["title"]);
    assert_eq!(statuses(create), [201, 400]);
    assert!(needs(create, &Scheme::Bearer));
    assert_eq!(
        statuses(op(&found, "DELETE", "/api/v1/todos/{todoID}")),
        [204, 404]
    );
    let raw = op(&found, "PATCH", "/raw");
    assert_eq!(params(raw), ["header:X-Trace?"]);
    assert_eq!(statuses(raw), [204, 400]);
    let hello = op(&found, "GET", "/hello/{name}");
    assert_eq!(hello.replies[0].mime.as_deref(), Some("text/plain"));
}

#[test]
fn vapor_three() {
    let found = read(&[(
        "Sources/App/routes.swift",
        r#"
import Vapor
public func routes(_ router: Router) throws {
    router.get("users", Int.parameter) { req -> String in
        let id = try req.parameters.next(Int.self)
        return "user"
    }
    router.post(Login.self, at: "login") { req, login -> HTTPStatus in
        return .ok
    }
}
struct Login: Content { var email: String }
"#,
    )]);
    assert_eq!(routes(&found), ["GET /users/{int}", "POST /login"]);
    let user = op(&found, "GET", "/users/{int}");
    assert_eq!(user.params[0].schema["type"], "integer");
    assert_eq!(fields(&found, op(&found, "POST", "/login")), ["email"]);
}

#[test]
fn hummingbird() {
    let found = read(&[
        (
            "Sources/App/main.swift",
            r#"
import Hummingbird
let router = Router()
router.get("health") { _, _ -> HTTPResponse.Status in .ok }
router.add(middleware: TokenAuthenticator())
router.group("orders")
    .get(":id", use: one)
    .post(use: create)
router.addRoutes(BookController().endpoints, atPath: "/books")
let app = Application(router: router)
try await app.runService()

struct TokenAuthenticator: AuthenticatorMiddleware {
    func authenticate(request: Request, context: Context) async throws -> User? {
        guard let bearer = request.headers.bearer else { return nil }
        return nil
    }
}
struct Order: ResponseEncodable, Decodable { let id: Int; let item: String }
func one(request: Request, context: Context) async throws -> Order {
    let id = try context.parameters.require("id", as: Int.self)
    let user = try context.requireIdentity()
    let full = request.uri.queryParameters.get("full", as: Bool.self)
    throw HTTPError(.notFound)
}
func create(request: Request, context: Context) async throws -> EditedResponse<Order> {
    let order = try await request.decode(as: Order.self, context: context)
    return EditedResponse(status: .created, response: order)
}
"#,
        ),
        (
            "Sources/App/BookController.swift",
            r#"
import Hummingbird
struct BookController {
    var endpoints: RouteCollection<AppContext> {
        return RouteCollection(context: AppContext.self)
            .get("{isbn}", use: self.book)
    }
    func book(request: Request, context: some RequestContext) async throws -> String { "book" }
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "GET /books/{isbn}",
            "GET /health",
            "GET /orders/{id}",
            "POST /orders",
        ]
    );
    let one = op(&found, "GET", "/orders/{id}");
    assert_eq!(params(one), ["path:id", "query:full?"]);
    assert_eq!(one.params[0].schema["type"], "integer");
    assert!(needs(one, &Scheme::Bearer));
    assert!(statuses(one).contains(&404));
    assert!(matches!(op(&found, "GET", "/health").auth, Auth::None));
    let create = op(&found, "POST", "/orders");
    assert_eq!(fields(&found, create), ["id", "item"]);
    assert_eq!(statuses(create), [201]);
}

#[test]
fn hummingbird_result_builder() {
    let found = read(&[(
        "Sources/App/main.swift",
        r#"
import Hummingbird
import HummingbirdRouter
let router = RouterBuilder(context: BasicRouterRequestContext.self) {
    CORSMiddleware()
    Get("/ping") { _, _ in "pong" }
    RouteGroup("users") {
        Get("{id}") { request, context in "user" }
        Route(.delete, "{id}") { request, context in HTTPResponse.Status.noContent }
        RouteGroup("admin") {
            Post { request, context in "x" }
        }
    }
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /users/{id}",
            "GET /ping",
            "GET /users/{id}",
            "POST /users/admin",
        ]
    );
    assert_eq!(statuses(op(&found, "DELETE", "/users/{id}")), [204]);
}

#[test]
fn kitura() {
    let found = read(&[(
        "Sources/App/main.swift",
        r#"
import Kitura
struct Item: Codable { let id: Int; let name: String }
struct Find: QueryParams { let name: String? }
class App {
    let router = Router()
    func postInit() {
        router.all("/public", middleware: StaticFileServer(path: "./public"))
        router.get("/hello/:name") { request, response, next in
            let name = request.parameters["name"] ?? ""
            let loud = request.queryParameters["loud"]
            response.headers["Content-Type"] = "text/html"
            response.status(.accepted).send("hi")
            next()
        }
        let admin = router.route("/admin")
        admin.delete("/cache") { request, response, next in
            try response.send(status: .noContent).end()
        }
        router.post("/items", handler: store)
        router.get("/items", handler: one)
        router.get("/find", handler: find)
    }
    func store(item: Item, completion: @escaping (Item?, RequestError?) -> Void) {
        completion(nil, .conflict)
    }
    func one(id: Int, completion: @escaping (Item?, RequestError?) -> Void) { completion(nil, .notFound) }
    func find(query: Find, completion: @escaping ([Item]?, RequestError?) -> Void) { }
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /admin/cache",
            "GET /find",
            "GET /hello/{name}",
            "GET /items/{id}",
            "GET /public/*",
            "POST /items",
        ]
    );
    let hello = op(&found, "GET", "/hello/{name}");
    assert_eq!(params(hello), ["path:name", "query:loud?"]);
    assert_eq!(statuses(hello), [202]);
    assert_eq!(hello.replies[0].mime.as_deref(), Some("text/html"));
    let store = op(&found, "POST", "/items");
    assert_eq!(fields(&found, store), ["id", "name"]);
    assert_eq!(statuses(store), [201, 409, 415, 422, 500]);
    let one = op(&found, "GET", "/items/{id}");
    assert_eq!(one.params[0].schema["type"], "integer");
    assert_eq!(statuses(one), [200, 404]);
    assert_eq!(params(op(&found, "GET", "/find")), ["query:name?"]);
    assert_eq!(statuses(op(&found, "DELETE", "/admin/cache")), [204]);
}

#[test]
fn perfect() {
    let found = read(&[(
        "Sources/main.swift",
        r#"
import PerfectHTTP
import PerfectHTTPServer
var api = Routes(baseUri: "/v1")
api.add(method: .get, uri: "/users/{id}", handler: { request, response in
    let id = request.urlVariables["id"]
    let deep = request.param(name: "deep")
    response.setHeader(.contentType, value: "text/html")
    response.setBody(string: "<b>x</b>")
    response.completed()
})
api.add(uris: ["/a", "/b"], handler: both)
func both(request: HTTPRequest, response: HTTPResponse) {
    response.status = .notFound
    response.completed()
}
var routes = Routes()
routes.add(api)
routes.add(Route(method: .post, uri: "/login", handler: both))
let data = ["servers": [["name": "x", "routes": [
    ["method": "get", "uri": "/table", "handler": both],
    ["method": "get", "uri": "/**", "handler": PerfectHTTPServer.HTTPHandler.staticFiles]
]]]]
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "ANY /v1/a",
            "ANY /v1/b",
            "GET /*",
            "GET /table",
            "GET /v1/users/{id}",
            "POST /login",
        ]
    );
    let user = op(&found, "GET", "/v1/users/{id}");
    assert_eq!(params(user), ["path:id", "query:deep?"]);
    assert_eq!(user.replies[0].mime.as_deref(), Some("text/html"));
    assert_eq!(statuses(op(&found, "POST", "/login")), [404]);
}

#[test]
fn hummingbird_methods_files_and_paths_of_run_time() {
    let found = read(&[(
        "Sources/App/main.swift",
        r#"
import Hummingbird
func build(verb: HTTPRequest.Method) -> Router<BasicRequestContext> {
    let router = Router()
    router.add(middleware: FileMiddleware("web", urlBasePath: "/static"))
    router.on("beds", method: .init("LINK")!) { _, _ in HTTPResponse.Status.noContent }
    router.on("pots", method: HTTPRequest.Method("UNLINK")!) { _, _ in HTTPResponse.Status.noContent }
    router.on("weeds", method: verb) { _, _ in HTTPResponse.Status.noContent }
    router.get("rows/{row}") { _, context in try context.parameters.require("row", as: Int.self).description }
    let place = RouterPath(ProcessInfo.processInfo.environment["PLACE"]!)
    router.get(place) { _, _ in "x" }
    return router
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "GET /rows/{row}",
            "GET /static/*",
            "LINK /beds",
            "UNLINK /pots"
        ]
    );
    let row = op(&found, "GET", "/rows/{row}");
    assert_eq!(row.replies[0].mime.as_deref(), Some("text/plain"));
    assert_eq!(row.params[0].schema["type"], "integer");
    let looks: Vec<u32> = found.needs_look.iter().map(|n| n.line).collect();
    assert_eq!(looks, [11, 8], "{:?}", found.needs_look);
}

#[test]
fn hummingbird_controllers_of_the_result_builder() {
    let found = read(&[(
        "Sources/App/main.swift",
        r#"
import Hummingbird
import HummingbirdRouter
struct Beds<Context: RouterRequestContext>: RouterController {
    var body: some RouterMiddleware<Context> {
        Get("beds") { _, _ in "all" }
        RouteGroup("beds/{bed}") {
            Delete(handler: self.clear)
            Pots()
        }
    }
    @Sendable func clear(_ r: Request, _ c: Context) async throws -> HTTPResponse.Status { .noContent }
}
struct Pots<Context: RouterRequestContext>: RouterController {
    var body: some RouterMiddleware<Context> {
        Get("pots") { _, _ in "pots" }
    }
}
let place = RouterPath(ProcessInfo.processInfo.environment["PLACE"]!)
let router = RouterBuilder(context: BasicRouterRequestContext.self) {
    RouteGroup("garden") {
        Beds()
    }
    Route(.init("LINK")!, "gate") { _, _ in HTTPResponse.Status.noContent }
}
let app = Application(router: router)
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /garden/beds/{bed}",
            "GET /garden/beds",
            "GET /garden/beds/{bed}/pots",
            "LINK /gate",
        ]
    );
}

#[test]
fn kitura_forms_and_what_it_answers_itself() {
    let found = read(&[(
        "Sources/App/main.swift",
        r#"
import Kitura
struct Seed: Codable { let id: Int; let name: String }
struct Find: QueryParams { let name: String }
let router = Router()
router.post("/letters", middleware: BodyParser())
router.post("/letters") { request, response, next in
    guard let form = request.body?.asURLEncoded, let from = form["from"], from != "" else {
        response.status(.badRequest)
        return next()
    }
    response.send(json: ["from": from])
    next()
}
router.put("/seeds") { (id: Int, seed: Seed, respond: (Seed?, RequestError?) -> Void) in
    respond(seed, nil)
}
router.get("/find") { (find: Find, respond: ([Seed]?, RequestError?) -> Void) in respond([], nil) }
"#,
    )]);
    let letters = op(&found, "POST", "/letters");
    assert_eq!(fields(&found, letters), ["from"]);
    assert_eq!(statuses(letters), [200, 400]);
    let ok = letters
        .replies
        .iter()
        .find(|r| r.status == Some(200))
        .unwrap();
    let schema = ok.schema.as_ref().unwrap();
    assert_eq!(schema["properties"]["from"]["type"], "string", "{schema}");
    assert_eq!(
        statuses(op(&found, "PUT", "/seeds/{id}")),
        [200, 415, 422, 500]
    );
    assert_eq!(statuses(op(&found, "GET", "/find")), [200, 400]);
}

#[test]
fn perfect_typed_routes_files_and_routes_for_all_methods() {
    let found = read(&[(
        "Sources/App/main.swift",
        r#"
import PerfectHTTP
struct Seed: Codable { let id: Int; let name: String }
struct Who { let name: String }
var routes = Routes()
var typed = TRoutes(baseUri: "/seeds", handler: who)
typed.add(TRoute(method: .delete, uri: "/{id}") { (who: Who) throws -> HTTPResponseNoContent in
    HTTPResponseNoContent(status: .noContent)
})
routes.add(typed)
routes.add(TRoute(method: .post, uri: "/seeds", handler: sow))
routes.add(uri: "/bell", handler: bell)
routes.add(method: .get, uri: "/web/**", handler: StaticFileHandler(documentRoot: "./web").handleRequest)
func who(request: HTTPRequest) throws -> Who { Who(name: "x") }
func sow(request: HTTPRequest) throws -> Seed {
    let seed: Seed = try request.decode()
    return seed
}
func bell(request: HTTPRequest, response: HTTPResponse) { response.completed(status: .noContent) }
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "ANY /bell",
            "DELETE /seeds/{id}",
            "GET /web/*",
            "POST /seeds"
        ]
    );
    assert_eq!(statuses(op(&found, "DELETE", "/seeds/{id}")), [204]);
    let sow = op(&found, "POST", "/seeds");
    assert_eq!(fields(&found, sow), ["id", "name"]);
    assert_eq!(answer(&found, sow, 200), ["id", "name"]);
}

#[test]
fn frameworks_nobody_listed_and_unknown_paths() {
    let found = read(&[
        (
            "Sources/Tiny/main.swift",
            r#"
import Tiny
server.get("/things/:id") { request in "x" }
"#,
        ),
        (
            "Sources/App/routes.swift",
            r#"
import Vapor
func routes(_ app: Application) throws {
    let base = Environment.get("BASE")
    app.get(base) { req in "x" }
}
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /things/{id}"]);
    assert_eq!(found.ops[0].framework, "generic");
    assert_eq!(found.needs_look.len(), 1);
    assert_eq!(found.needs_look[0].line, 5);
}

#[test]
fn vapor_values_of_the_request() {
    let found = read(&[(
        "Sources/App/routes.swift",
        r#"
import Vapor
struct Scan: Content { var page: File; var note: String? }
struct Shelves { static let root: PathComponent = "shelves" }
func routes(_ app: Application) throws {
    let spare = Environment.get("SPARE") ?? "spare/part"
    app.get(spare.pathComponents) { _ in "x" }
    app.on(.PURGE, "shelves") { _ in HTTPStatus.accepted }
    app.get(PathComponent(stringLiteral: "plain")) { req in req.parameters.getCatchall().joined(separator: "-") }
    app.post(Shelves.root, "scan") { req -> HTTPStatus in
        let scan = try req.content.decode(Scan.self)
        return .created
    }
    app.patch(Shelves.root, ":shelf") { req -> [String: String] in
        let label: String = try req.content.get(at: "label")
        return ["shelf": try req.parameters.require("shelf"), "label": label]
    }
    for wall in ["north", "south"] {
        app.get("walls", .constant(wall)) { _ in wall }
    }
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "GET /plain",
            "GET /spare/part",
            "GET /walls/north",
            "GET /walls/south",
            "PATCH /shelves/{shelf}",
            "POST /shelves/scan",
            "PURGE /shelves",
        ]
    );
    assert!(found.needs_look.is_empty());
    let scan = op(&found, "POST", "/shelves/scan");
    assert_eq!(mime(scan), "multipart/form-data");
    assert_eq!(statuses(scan), [201, 400]);
    let label = op(&found, "PATCH", "/shelves/{shelf}");
    assert_eq!(fields(&found, label), ["label"]);
    let Request::Bodies { bodies, .. } = &label.request else {
        panic!("no body");
    };
    assert_eq!(bodies[0].schema["properties"]["label"]["type"], "string");
    let north = op(&found, "GET", "/walls/north");
    assert_eq!(north.replies[0].mime.as_deref(), Some("text/plain"));
}

#[test]
fn a_framework_without_a_route_is_not_silent() {
    let text = "import Vapor\nlet app = try await Application.make(.detect())\n";
    let found = read(&[("Sources/App/main.swift", text)]);
    assert!(found.ops.is_empty());
    let looks: Vec<&str> = found.needs_look.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(looks, ["Vapor"]);

    let plain = read(&[("Sources/Tool/main.swift", "import Foundation\nprint(1)\n")]);
    assert!(plain.needs_look.is_empty());
}
