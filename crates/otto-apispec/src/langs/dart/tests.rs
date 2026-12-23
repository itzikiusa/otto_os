//! One small invented program per framework.

use super::items::add_file;
use super::read_program;
use crate::langs::tokens::check::{answer, fields, mime, needs, op, params, routes, statuses};
use crate::langs::tokens::syn::Program;
use crate::langs::{Found, LanguageReader, RepoFiles};
use crate::model::{Auth, Op, Scheme};
use serde_json::Value;

fn read(files: &[(&str, &str)]) -> Found {
    let mut p = Program::default();
    for (rel, text) in files {
        add_file(&mut p, rel, text);
    }
    read_program(&p)
}

#[test]
fn shelf_router_across_files() {
    let found = read(&[
        (
            "bin/server.dart",
            r#"
import 'dart:convert';
import 'package:shelf/shelf.dart';
import 'package:shelf_router/shelf_router.dart';
import 'package:api/users.dart';

final _router = Router()
  ..get('/', _root)
  ..get('/echo/<message>', _echo)
  ..add('PURGE', '/cache', _root)
  ..all('/any', _root)
  ..mount('/users/', UserApi(Repo()).router.call)
  ..mount('/admin', Pipeline().addMiddleware(checkToken()).addHandler(adminRouter()));

Response _root(Request req) => Response.ok('Hello');
Response _echo(Request request, String message) {
  final loud = request.url.queryParameters['loud'];
  return Response.ok('$message\n', headers: {'content-type': 'text/html'});
}
Middleware checkToken() => (inner) => (request) {
  final header = request.headers['Authorization'];
  if (header == null || !header.startsWith('Bearer ')) return Response.forbidden('no');
  return inner(request);
};
Handler adminRouter() {
  final router = Router();
  router.delete('/things/<id|[0-9]+>', (Request request, String id) => Response(204));
  return router;
}
void main(List<String> args) async {
  final handler = Pipeline().addMiddleware(logRequests()).addHandler(_router.call);
  await serve(handler, InternetAddress.anyIPv4, 8080);
}
"#,
        ),
        (
            "lib/users.dart",
            r#"
import 'dart:convert';
import 'package:shelf/shelf.dart';
import 'package:shelf_router/shelf_router.dart';
part 'users.g.dart';

class User {
  final int id;
  final String name;
  final String? mail;
  User(this.id, this.name, this.mail);
  factory User.fromJson(Map<String, dynamic> json) => User(json['id'], json['name'], json['mail']);
  Map<String, dynamic> toJson() => {'id': id, 'full_name': name, if (mail != null) 'mail': mail};
}
class UserApi {
  final Repo repo;
  UserApi(this.repo);

  /// Every user.
  @Route.get('/')
  Future<Response> all(Request request) async {
    final List<User> users = await repo.all();
    return Response.ok(jsonEncode(users.map((u) => u.toJson()).toList()),
        headers: {'Content-Type': 'application/json'});
  }

  @Route.post('/')
  Future<Response> create(Request request) async {
    final body = jsonDecode(await request.readAsString()) as Map<String, dynamic>;
    final user = User.fromJson(body);
    return Response(201, body: jsonEncode(user), headers: {'content-type': 'application/json'});
  }

  @Route('PATCH', '/<id>')
  Future<Response> rename(Request request, String id) async {
    final data = jsonDecode(await request.readAsString());
    final name = data['name'] as String;
    if (name.isEmpty) { return Response.badRequest(body: 'empty'); }
    return Response.ok(jsonEncode({'ok': true}));
  }

  Router get router => _$UserApiRouter(this);
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "ANY /any",
            "DELETE /admin/things/{id}",
            "GET /",
            "GET /echo/{message}",
            "GET /users/",
            "PATCH /users/{id}",
            "POST /users/",
            "PURGE /cache",
        ]
    );
    let echo = op(&found, "GET", "/echo/{message}");
    assert_eq!(params(echo), ["path:message", "query:loud?"]);
    assert_eq!(echo.replies[0].mime.as_deref(), Some("text/html"));
    let all = op(&found, "GET", "/users/");
    assert_eq!(answer(&found, all, 200), ["full_name", "id", "mail"]);
    assert_eq!(all.summary.as_deref(), Some("Every user"));
    let create = op(&found, "POST", "/users/");
    assert_eq!(statuses(create), [201]);
    assert_eq!(fields(&found, create), ["full_name", "id", "mail"]);
    let rename = op(&found, "PATCH", "/users/{id}");
    assert_eq!(fields(&found, rename), ["name"]);
    assert_eq!(statuses(rename), [200, 400]);
    assert!(needs(
        op(&found, "DELETE", "/admin/things/{id}"),
        &Scheme::Bearer
    ));
    assert!(matches!(all.auth, Auth::None));
}

#[test]
fn dart_frog() {
    let found = read(&[
        (
            "routes/index.dart",
            r#"
import 'package:dart_frog/dart_frog.dart';
Response onRequest(RequestContext context) => Response(body: 'Welcome');
"#,
        ),
        (
            "routes/api/_middleware.dart",
            r#"
import 'package:dart_frog/dart_frog.dart';
import 'package:dart_frog_auth/dart_frog_auth.dart';
Handler middleware(Handler handler) => handler
    .use(requestLogger())
    .use(bearerAuthentication<User>(authenticator: (context, token) async => null));
"#,
        ),
        (
            "routes/api/todos/[id].dart",
            r#"
import 'dart:io';
import 'package:dart_frog/dart_frog.dart';
Future<Response> onRequest(RequestContext context, String id) async {
  switch (context.request.method) {
    case HttpMethod.get:
      return _get(context, id);
    case HttpMethod.put:
      return _put(context, id);
    case HttpMethod.delete:
    case HttpMethod.post:
      return Response(statusCode: HttpStatus.methodNotAllowed);
  }
}
Future<Response> _get(RequestContext context, String id) async {
  final wide = context.request.uri.queryParameters['wide'];
  return Response.json(body: {'id': id, 'done': true});
}
Future<Response> _put(RequestContext context, String id) async {
  final body = await context.request.json() as Map<String, dynamic>;
  final title = body['title'] as String?;
  if (title == null) return Response.json(statusCode: HttpStatus.badRequest, body: {'error': 'title'});
  return Response(statusCode: HttpStatus.noContent);
}
"#,
        ),
        (
            "routes/files/[...path].dart",
            r#"
import 'package:dart_frog/dart_frog.dart';
Response onRequest(RequestContext context, String path) {
  if (context.request.method != HttpMethod.get) {
    return Response(statusCode: 405);
  }
  return Response(body: path);
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "ANY /",
            "GET /api/todos/{id}",
            "GET /files/{path}",
            "PUT /api/todos/{id}",
        ]
    );
    let get = op(&found, "GET", "/api/todos/{id}");
    assert_eq!(params(get), ["path:id", "query:wide?"]);
    assert_eq!(answer(&found, get, 200), ["done", "id"]);
    assert!(needs(get, &Scheme::Bearer));
    let put = op(&found, "PUT", "/api/todos/{id}");
    assert_eq!(fields(&found, put), ["title"]);
    assert_eq!(statuses(put), [204, 400]);
    assert!(matches!(op(&found, "ANY", "/").auth, Auth::None));
}

#[test]
fn serverpod() {
    let found = read(&[(
        "server/lib/src/endpoints/user_profile_endpoint.dart",
        r#"
import 'package:serverpod/serverpod.dart';
abstract class BaseEndpoint extends Endpoint {
  Future<String> version(Session session) async => '1';
}
class UserProfileEndpoint extends BaseEndpoint {
  @override
  bool get requireLogin => true;
  /// Finds one.
  Future<Profile?> find(Session session, String name, {int? limit}) async => null;
  Future<void> clear(Session session) async {}
  Future<int> _count(Session session) async => 1;
  @doNotGenerate
  Future<int> hidden(Session session) async => 1;
  Stream<int> ticks(Session session) async* {}
}
class Profile { final String name; Profile({required this.name}); }
class StatusRoute extends Route {
  StatusRoute() : super(methods: {Method.get, Method.post}, host: 'health.example');
  @override
  Future<Result> handleCall(Session session, Request request) async {
    return Response.ok(body: Body.fromString(jsonEncode({'up': true}), mimeType: MimeType.json));
  }
}
class Crud extends Route {
  @override
  void injectIn(RelicRouter router) {
    router..get('/', _list)..get('/:id', _one);
  }
  Future<Result> _list(Request request) async => Response.ok(body: Body.fromString('x'));
  Future<Result> _one(Request request) async => Response.notFound();
}
void run(List<String> args) async {
  final pod = Serverpod(args, Protocol(), Endpoints());
  pod.webServer.addRoute(StatusRoute(), '/status');
  pod.webServer.addRoute(Crud(), '/crud');
  await pod.start();
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "GET /crud",
            "GET /crud/{id}",
            "GET /status",
            "POST /status",
            "POST /userProfile/clear",
            "POST /userProfile/find",
            "POST /userProfile/version",
        ]
    );
    let find = op(&found, "POST", "/userProfile/find");
    assert_eq!(fields(&found, find), ["limit", "name"]);
    assert_eq!(answer(&found, find, 200), ["name"]);
    assert!(needs(find, &Scheme::Bearer));
    assert_eq!(answer(&found, op(&found, "GET", "/status"), 200), ["up"]);
    assert_eq!(
        op(&found, "GET", "/status").host.as_deref(),
        Some("health.example")
    );
    assert!(op(&found, "GET", "/crud").host.is_none());
    assert_eq!(statuses(op(&found, "GET", "/crud/{id}")), [404]);
    assert_eq!(found.needs_look.len(), 0);
}

#[test]
fn conduit() {
    let found = read(&[(
        "lib/channel.dart",
        r#"
import 'package:conduit/conduit.dart';
class AppChannel extends ApplicationChannel {
  late ManagedContext context;
  late AuthServer authServer;
  @override
  Controller get entryPoint {
    final router = Router(basePath: '/v1');
    router.route('/users/[:id]')
        .link(() => Authorizer.bearer(authServer))!
        .link(() => UserController(context));
    router.route('/health').linkFunction((request) async => Response.ok({'up': true}));
    router.route('/files/*').link(() => FileController('public/'));
    return router;
  }
}
class User extends ManagedObject<_User> implements _User {}
class _User {
  @primaryKey
  int? id;
  @Column(unique: true)
  String? name;
}
class UserController extends ResourceController {
  UserController(this.context);
  final ManagedContext context;
  @Operation.get()
  Future<Response> all({@Bind.query('name') String? name, @Bind.header('x-tenant') required String tenant}) async {
    final query = Query<User>(context);
    return Response.ok(await query.fetch());
  }
  @Operation.get('id')
  Future<Response> one(@Bind.path('id') int id) async {
    final query = Query<User>(context)..where((u) => u.id).equalTo(id);
    final user = await query.fetchOne();
    if (user == null) return Response.notFound();
    return Response.ok(user);
  }
  @Operation.post()
  Future<Response> add(@Bind.body(ignore: ['id']) User user) async => Response.created('/x', body: user);
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "ANY /v1/health",
            "GET /v1/files/*",
            "GET /v1/users",
            "GET /v1/users/{id}",
            "POST /v1/users",
        ]
    );
    let all = op(&found, "GET", "/v1/users");
    assert_eq!(params(all), ["header:x-tenant", "query:name?"]);
    assert_eq!(answer(&found, all, 200), ["id", "name"]);
    assert!(needs(all, &Scheme::Bearer));
    let one = op(&found, "GET", "/v1/users/{id}");
    assert_eq!(one.params[0].schema["type"], "integer");
    assert_eq!(statuses(one), [200, 400, 401, 403, 404]);
    let add = op(&found, "POST", "/v1/users");
    assert_eq!(fields(&found, add), ["id", "name"]);
    assert_eq!(statuses(add), [201, 400, 401, 403]);
}

#[test]
fn alfred() {
    let found = read(&[(
        "bin/main.dart",
        r#"
import 'package:alfred/alfred.dart';
FutureOr checkLogin(HttpRequest req, HttpResponse res) async {
  if (req.headers.value('Authorization') != 'Bearer x') throw AlfredException(401, {'message': 'no'});
}
void main() async {
  final app = Alfred();
  app.all('*', cors(origin: 'x'));
  app.get('/text', (req, res) => 'Text');
  app.get('/item/:id:int', (req, res) { return {'id': req.params['id'], 'q': req.uri.queryParameters['q']}; });
  app.post('/item', (req, res) async {
    final body = await req.bodyAsJsonMap;
    final name = body['name'] as String;
    res.statusCode = 201;
    await res.json({'name': name});
  }, middleware: [checkLogin]);
  final api = app.route('/api', middleware: [checkLogin]);
  api.delete('/x', (req, res) => throw AlfredException(404, 'gone'));
  app.get('/files/*', (req, res) => Directory('test/files'));
  await app.listen();
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /api/x",
            "GET /files/*",
            "GET /item/{id}",
            "GET /text",
            "POST /item",
        ]
    );
    let item = op(&found, "GET", "/item/{id}");
    assert_eq!(params(item), ["path:id", "query:q?"]);
    assert_eq!(item.params[0].schema["type"], "integer");
    assert_eq!(answer(&found, item, 200), ["id", "q"]);
    let add = op(&found, "POST", "/item");
    assert_eq!(statuses(add), [201]);
    assert_eq!(fields(&found, add), ["name"]);
    assert!(needs(add, &Scheme::Bearer));
    assert!(needs(op(&found, "DELETE", "/api/x"), &Scheme::Bearer));
    assert_eq!(statuses(op(&found, "DELETE", "/api/x")), [404]);
}

#[test]
fn angel() {
    let found = read(&[(
        "lib/server.dart",
        r#"
import 'package:angel3_framework/angel3_framework.dart';
Future<void> configureServer(Angel app) async {
  app.get('/hello', (req, res) => 'hi');
  app.group('/api', (router) {
    router.get('/things/int:id', (req, res) async {
      res.statusCode = 202;
      return {'id': req.params['id']};
    });
  }, middleware: [requireToken]);
  app.chain([requireToken]).post('/save', (req, res) async {
    await req.parseBody();
    var name = req.bodyAsMap['name'] as String;
    return {'name': name};
  });
  app.use('/api/todos', TodoService());
  await app.configure(PersonController().configureServer);
}
bool requireToken(RequestContext req, ResponseContext res) {
  if (req.headers!.value('authorization') != 'Bearer x') throw AngelHttpException.notAuthenticated();
  return true;
}
class Todo { String? id; String text = ''; }
class TodoService extends Service<String, Todo> {
  @override
  Future<List<Todo>> index([Map<String, dynamic>? params]) async => [];
  @override
  Future<Todo> create(Todo data, [Map<String, dynamic>? params]) async => data;
}
@Expose('/people')
class PersonController extends Controller {
  @Expose('/:name', method: 'PUT')
  String rename(String name) => 'x';
  String getFriends(int id) => 'y';
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /api/todos",
            "DELETE /api/todos/{id}",
            "GET /api/things/{id}",
            "GET /api/todos",
            "GET /api/todos/{id}",
            "GET /hello",
            "GET /people/friends/{id}",
            "PATCH /api/todos/{id}",
            "POST /api/todos",
            "POST /api/todos/{id}",
            "POST /save",
            "PUT /api/todos/{id}",
            "PUT /people/{name}",
        ]
    );
    let thing = op(&found, "GET", "/api/things/{id}");
    assert_eq!(thing.params[0].schema["type"], "integer");
    assert_eq!(statuses(thing), [202]);
    assert!(needs(thing, &Scheme::Bearer));
    let save = op(&found, "POST", "/save");
    assert_eq!(mime(save), "application/json");
    assert_eq!(fields(&found, save), ["name"]);
    let create = op(&found, "POST", "/api/todos");
    assert_eq!(statuses(create), [201]);
    assert_eq!(fields(&found, create), ["id", "text"]);
}

#[test]
fn frameworks_nobody_listed_and_unknown_paths() {
    let found = read(&[
        (
            "bin/tiny.dart",
            r#"
import 'package:tiny/tiny.dart';
void main() { final app = Tiny(); app.get('/things/:id', (req) => 'x'); }
"#,
        ),
        (
            "bin/server.dart",
            r#"
import 'package:shelf_router/shelf_router.dart';
void main() {
  final base = Platform.environment['BASE'];
  final router = Router();
  router.get(base, (Request r) => Response.ok(''));
}
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /things/{id}"]);
    assert_eq!(found.ops[0].framework, "generic");
    assert_eq!(found.needs_look.len(), 1);
    assert_eq!(found.needs_look[0].line, 6);
}

/// The schema of one field, with references followed.
fn part(found: &Found, op: &Op, status: i64, field: &str) -> Value {
    let reply = op.replies.iter().find(|r| r.status == Some(status));
    let mut at = reply.and_then(|r| r.schema.clone()).unwrap_or_default();
    if at["type"] == "array" {
        at = at["items"].clone();
    }
    if let Some(name) = at["$ref"].as_str().and_then(|r| r.rsplit('/').next()) {
        at = found.components.schemas[name].clone();
    }
    at["properties"][field].clone()
}

#[test]
fn what_comes_back_as_it_was_sent() {
    let found = read(&[(
        "bin/main.dart",
        r#"
import 'package:alfred/alfred.dart';
class Wing {
  final double span;
  Wing(this.span);
  Map<String, dynamic> toJson() => {'span': span};
}
class Kite {
  final List<Wing> wings;
  final String? owner;
  Kite(this.wings, this.owner);
  factory Kite.fromJson(Map<String, dynamic> json) => Kite([for (final w in json['wings']) Wing(w['span'])], json['owner']);
  Map<String, dynamic> toJson() => {'wings': [for (final w in wings) w.toJson()], 'owner': owner, 'at': {'x': 1}};
}
final _first = Kite([], null);
void main() async {
  final app = Alfred();
  app.all('*', cors(origin: '*'));
  app.options('/kites', (req, res) { res.statusCode = 204; return null; });
  app.get('/kites', (req, res) => [_first.toJson()]);
  app.put('/kites', (req, res) async => Kite.fromJson(await req.bodyAsJsonMap));
  app.get('/kites/:n:int/:code', (req, res) => {'n': req.params['n'], 'code': req.params['code'], 'verb': req.method});
  app.post('/pictures', (req, res) async {
    final form = await req.bodyAsJsonMap;
    final sheet = form['sheet'];
    if (sheet is! HttpBodyFileUpload) throw AlfredException(400, 'none');
    return {'file': sheet.filename, 'title': form['title']};
  });
  app.get('/icon', (req, res) => File('public/icon.png'));
}
"#,
    )]);
    let list = op(&found, "GET", "/kites");
    assert_eq!(answer(&found, list, 200), ["at", "owner", "wings"]);
    assert_eq!(part(&found, list, 200, "owner")["nullable"], true);
    assert_eq!(part(&found, list, 200, "wings")["type"], "array");
    assert_eq!(
        op(&found, "PUT", "/kites").replies[0].mime.as_deref(),
        Some("text/plain")
    );
    let one = op(&found, "GET", "/kites/{n}/{code}");
    assert_eq!(part(&found, one, 200, "n")["type"], "integer");
    assert_eq!(part(&found, one, 200, "code")["type"], "string");
    assert_eq!(part(&found, one, 200, "verb")["type"], "string");
    let post = op(&found, "POST", "/pictures");
    assert_eq!(
        (mime(post), fields(&found, post)),
        (
            "multipart/form-data",
            vec!["sheet".to_owned(), "title".to_owned()]
        )
    );
    assert_eq!(part(&found, post, 200, "file")["type"], "string");
    assert_eq!(
        op(&found, "GET", "/icon").replies[0].mime.as_deref(),
        Some("image/png")
    );
    assert_eq!(statuses(op(&found, "OPTIONS", "/kites")), [200]);
}

#[test]
fn a_frog_beside_routers_and_sockets() {
    let found = read(&[
        (
            "main.dart",
            r#"
import 'package:dart_frog/dart_frog.dart';
Future<HttpServer> run(Handler handler, InternetAddress ip, int port) {
  final extra = Router()..get('/extra', (RequestContext context) => Response(statusCode: 204));
  return serve(Cascade().add(extra.call).add(handler).handler, ip, port);
}
"#,
        ),
        (
            "routes/chat.dart",
            r#"
import 'package:dart_frog/dart_frog.dart';
Future<Response> onRequest(RequestContext context) async {
  final open = webSocketHandler((channel, protocol) {});
  return open(context);
}
"#,
        ),
        (
            "routes/pens/index.dart",
            r#"
import 'package:dart_frog/dart_frog.dart';
Future<Response> onRequest(RequestContext context) async {
  if (context.request.method != HttpMethod.post) return Response(statusCode: 405);
  final body = await context.request.json() as Map<String, dynamic>;
  return Response.json(body: {'ink': body['ink'], 'owner': context.read<Owner>().name});
}
class Owner { final String name; Owner(this.name); }
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /chat", "GET /extra", "POST /pens"]);
    assert_eq!(statuses(op(&found, "GET", "/chat")), [101]);
    let pens = op(&found, "POST", "/pens");
    assert_eq!(statuses(pens), [200]);
    assert_eq!(part(&found, pens, 200, "ink"), serde_json::json!({}));
    assert_eq!(part(&found, pens, 200, "owner")["type"], "string");
}

#[test]
fn a_generated_serverpod_and_its_web_server() {
    let found = read(&[
        (
            "lib/src/generated/serverpod.dart",
            "import 'package:serverpod/serverpod.dart' as _is;\nclass Serverpod extends _is.Serverpod { Serverpod(List<String> args) : super(args, 1); }",
        ),
        (
            "lib/server.dart",
            r#"
import 'package:serverpod/serverpod.dart';
import 'src/generated/serverpod.dart' as generated;
Serverpod make(List<String> args) {
  final pod = generated.Serverpod(args);
  pod.webServer.addRoute(StaticRoute.directory(Directory('web')), '/web');
  pod.webServer.addRoute(One(), '/one');
  return pod;
}
class One extends Route { Future<Result> handleCall(Session s, Request r) async => Response.noContent(); }
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /one", "GET /web/*"]);
    assert_eq!(statuses(op(&found, "GET", "/one")), [204]);
}

#[test]
fn one_conduit_operation_on_two_paths() {
    let found = read(&[(
        "lib/channel.dart",
        r#"
import 'package:conduit_core/conduit_core.dart';
class Channel extends ApplicationChannel {
  Controller get entryPoint {
    final router = Router();
    router.route('/crews/[:crew/[tasks]]').link(() => CrewController());
    router.route('/feed').linkFunction((request) async { final s = await WebSocketTransformer.upgrade(request.raw); return null; });
    return router;
  }
}
class Task extends Serializable {
  int size = 0;
  DateTime? due;
  Map<String, dynamic> asMap() => {'size': size, 'due': due?.toIso8601String()};
  void readFromMap(Map<String, dynamic> object) { size = object['size'] as int; }
}
class CrewController extends ResourceController {
  @Operation.put('crew')
  Future<Response> give(@Bind.path('crew') String crew, @Bind.body() Task task) async => Response.ok(task);
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        ["GET /feed", "PUT /crews/{crew}", "PUT /crews/{crew}/tasks"]
    );
    let put = op(&found, "PUT", "/crews/{crew}/tasks");
    assert_eq!(fields(&found, put), ["due", "size"]);
    assert_eq!(part(&found, put, 200, "due")["nullable"], true);
}

#[test]
fn text_of_shelf_and_angels_errors() {
    let found = read(&[(
        "bin/shelf.dart",
        r#"
import 'package:shelf/shelf.dart';
import 'package:shelf_router/shelf_router.dart';
void main() {
  final app = Router();
  app.put('/raw', (Request request) async => Response.ok(jsonEncode({'n': 1})));
  app.post('/raw', (Request request) async => Response(201, body: await request.readAsString()));
}
"#,
    )]);
    assert_eq!(
        op(&found, "PUT", "/raw").replies[0].mime.as_deref(),
        Some("text/plain")
    );
    assert_eq!(mime(op(&found, "POST", "/raw")), "*/*");
    let found = read(&[(
        "bin/angel.dart",
        r#"
import 'package:angel3_framework/angel3_framework.dart';
import 'package:angel3_static/angel3_static.dart';
void main() {
  final app = Angel();
  app.use('/rocks', MapService());
  app.get('/rocks/first', (req, res) => throw AngelHttpException.notFound());
  final folder = VirtualDirectory(app, fs, source: fs.directory('web'));
  app.get('/web/*', folder.handleRequest);
  app.post('/scans', (req, res) async { final f = req.uploadedFiles!.first; return {'name': f.filename, 'by': req.bodyAsMap['by']}; });
}
"#,
    )]);
    assert_eq!(
        answer(&found, op(&found, "POST", "/rocks"), 201),
        ["created_at", "id", "updated_at"]
    );
    let mimes: Vec<_> = op(&found, "GET", "/rocks/first")
        .replies
        .iter()
        .filter_map(|r| r.mime.clone())
        .collect();
    assert_eq!(mimes, ["text/html", "application/json"]);
    assert_eq!(
        op(&found, "GET", "/web/*").replies[0].mime.as_deref(),
        Some("*/*")
    );
    let scans = op(&found, "POST", "/scans");
    assert_eq!(
        (mime(scans), fields(&found, scans)),
        ("multipart/form-data", vec!["by".to_owned()])
    );
}

/// Read files as they lie in a folder.
fn read_folder(files: &[(&str, &str)]) -> Found {
    let dir = tempfile::tempdir().expect("temp folder");
    for (rel, text) in files {
        let at = dir.path().join(rel);
        std::fs::create_dir_all(at.parent().expect("parent")).expect("folder");
        std::fs::write(at, text).expect("file");
    }
    let repo = RepoFiles::open(dir.path(), &crate::ReadControl::default());
    super::DartReader.read(&repo)
}

#[test]
fn a_framework_that_the_own_library_hands_on() {
    let found = read_folder(&[
        ("pubspec.yaml", "name: pens_test\n"),
        (
            "lib/pens_test.dart",
            "library pens_test;\nexport 'package:conduit/conduit.dart';\nexport 'channel.dart';\n",
        ),
        (
            "lib/channel.dart",
            r#"
import 'package:pens_test/pens_test.dart';
part 'routes.dart';
class PenChannel extends ApplicationChannel {
  late AuthServer authServer;
  @override
  Controller get entryPoint {
    final router = Router();
    router.route('/auth/form').link(() => AuthRedirectController(authServer));
    more(router);
    return router;
  }
}
"#,
        ),
        (
            "lib/routes.dart",
            r#"
part of 'channel.dart';
void more(Router router) {
  router.route('/pens').linkFunction((request) async => Response.ok([]));
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        ["ANY /pens", "GET /auth/form", "POST /auth/form"]
    );
}

#[test]
fn a_page_of_dart_frog_that_refuses_methods_with_a_helper() {
    let found = read(&[
        (
            "routes/pens/index.dart",
            r#"
import 'package:dart_frog/dart_frog.dart';
import 'package:shop/answers.dart';
Future<Response> onRequest(RequestContext context) async {
  return switch (context.request.method) {
    HttpMethod.get => Response.json(body: []),
    HttpMethod.post => _add(context),
    _ => refused(),
  };
}
Future<Response> _add(RequestContext context) async => Response(statusCode: 201);
"#,
        ),
        (
            "routes/caps/index.dart",
            r#"
import 'package:dart_frog/dart_frog.dart';
import 'package:shop/answers.dart';
Response onRequest(RequestContext context) {
  if (context.request.method == HttpMethod.put) return Response();
  return notThat;
}
"#,
        ),
        (
            "lib/answers.dart",
            r#"
import 'package:dart_frog/dart_frog.dart';
final notThat = Response(statusCode: 405);
Response refused() => Response(statusCode: HttpStatus.methodNotAllowed);
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /pens", "POST /pens", "PUT /caps"]);
}

#[test]
fn routes_from_a_map() {
    let found = read(&[(
        "bin/main.dart",
        r#"
import 'package:shelf/shelf.dart';
import 'package:shelf_router/shelf_router.dart';
Response pens(Request r) => Response.ok('');
void main() {
  final app = Router();
  final all = {'/pens': pens, '/caps': pens};
  all.forEach((path, handler) => app.get(path, handler));
  for (final e in all.entries) { app.put(e.key, e.value); }
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        ["GET /caps", "GET /pens", "PUT /caps", "PUT /pens"]
    );
}
