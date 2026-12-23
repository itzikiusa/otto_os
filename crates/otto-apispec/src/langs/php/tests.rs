//! One small invented program per framework.

use super::items::add_file;
use super::{read_program, Settings};
use crate::langs::tokens::check::{answer, fields, mime, needs, op, params, routes, statuses};
use crate::langs::tokens::syn::Program;
use crate::langs::Found;
use crate::model::{Auth, Op, Request, Scheme};
use serde_json::{json, Value};

fn read(files: &[(&str, &str)], settings: &Settings) -> Found {
    let mut p = Program::default();
    for (rel, text) in files {
        add_file(&mut p, rel, text);
    }
    read_program(&p, settings)
}

fn looks(found: &Found) -> Vec<String> {
    found
        .needs_look
        .iter()
        .map(|l| format!("{}:{} {}", l.file, l.line, l.text))
        .collect()
}

#[test]
fn laravel_across_files() {
    let found = read(
        &[
            (
                "bootstrap/app.php",
                r#"<?php
use Illuminate\Foundation\Application;
return Application::configure(basePath: dirname(__DIR__))
    ->withRouting(web: __DIR__.'/../routes/web.php', api: __DIR__.'/../routes/api.php', health: '/up')
    ->withMiddleware(function (Middleware $middleware) {
        $middleware->alias(['key' => \App\Http\Middleware\NeedsKey::class]);
    })->create();
"#,
            ),
            (
                "routes/web.php",
                r#"<?php
use Illuminate\Support\Facades\Route;
Route::view('/', 'welcome');
Route::redirect('/old', '/new', 301);
Route::get('/hello/{name?}', function (string $name = 'x') { return 'Hello '.$name; });
"#,
            ),
            (
                "routes/api.php",
                r#"<?php
use App\Http\Controllers\{PostController, CommentController};
use Illuminate\Support\Facades\Route;

Route::middleware('auth:sanctum')->prefix('v1')->group(function () {
    Route::apiResource('posts', PostController::class)->except(['destroy']);
    Route::resource('posts.comments', CommentController::class)->shallow()->only(['index', 'show']);
    Route::controller(PostController::class)->group(function () {
        Route::post('/posts/{id}/publish', 'publish')->whereNumber('id')->withoutMiddleware('x');
    });
});
Route::group(['prefix' => 'open', 'middleware' => ['key']], base_path('routes/open.php'));
"#,
            ),
            (
                "routes/open.php",
                r#"<?php
use Illuminate\Support\Facades\Route;
Route::match(['get', 'post'], 'ping', 'App\Http\Controllers\PostController@ping');
"#,
            ),
            (
                "app/Http/Middleware/NeedsKey.php",
                r#"<?php
namespace App\Http\Middleware;
class NeedsKey { public function handle($request, $next) {
    if ($request->header('X-Api-Key') !== 'x') { abort(401); } return $next($request);
} }
"#,
            ),
            (
                "app/Http/Requests/StorePost.php",
                r#"<?php
namespace App\Http\Requests;
use Illuminate\Foundation\Http\FormRequest;
class StorePost extends FormRequest {
    public function rules(): array { return ['title' => 'required|string|max:80', 'tags.*' => ['integer']]; }
}
"#,
            ),
            (
                "app/Models/Post.php",
                r#"<?php
namespace App\Models;
use Illuminate\Database\Eloquent\Model;
/**
 * @property int $id
 * @property string|null $title
 */
class Post extends Model {}
"#,
            ),
            (
                "app/Http/Controllers/PostController.php",
                r#"<?php
namespace App\Http\Controllers;
use App\Http\Requests\StorePost;
use App\Models\Post;
use Illuminate\Http\Request;
class PostController extends Controller {
    /** All posts. */
    public function index(Request $request) {
        $page = $request->integer('page');
        return response()->json(Post::all());
    }
    public function store(StorePost $request) { return Post::create($request->validated()); }
    public function show(Post $post) { return $post; }
    public function update(Request $request, Post $post) {
        $request->validate(['title' => 'string']);
        return response()->noContent();
    }
    public function publish(int $id) {
        $post = Post::findOrFail($id);
        return response()->json(['ok' => true, 'post' => $post], 202);
    }
    public function ping() { return response('pong', 200, ['Content-Type' => 'text/plain']); }
}
"#,
            ),
        ],
        &Settings::default(),
    );
    assert_eq!(
        routes(&found),
        [
            "ANY /old",
            "GET /",
            "GET /api/open/ping",
            "GET /api/v1/comments/{comment}",
            "GET /api/v1/posts",
            "GET /api/v1/posts/{post}",
            "GET /api/v1/posts/{post}/comments",
            "GET /hello/{name}",
            "GET /up",
            "PATCH /api/v1/posts/{post}",
            "POST /api/open/ping",
            "POST /api/v1/posts",
            "POST /api/v1/posts/{id}/publish",
            "PUT /api/v1/posts/{post}",
        ]
    );
    let index = op(&found, "GET", "/api/v1/posts");
    assert_eq!(params(index), ["query:page?"]);
    assert_eq!(index.summary.as_deref(), Some("All posts"));
    assert!(needs(index, &Scheme::Bearer));
    let store = op(&found, "POST", "/api/v1/posts");
    assert_eq!(fields(&found, store), ["tags", "title"]);
    assert_eq!(statuses(store), [201, 422]);
    assert_eq!(answer(&found, store, 201), ["id", "title"]);
    let publish = op(&found, "POST", "/api/v1/posts/{id}/publish");
    assert_eq!(publish.params[0].schema["type"], "integer");
    assert_eq!(statuses(publish), [202, 404]);
    assert_eq!(answer(&found, publish, 202), ["ok", "post"]);
    let ping = op(&found, "GET", "/api/open/ping");
    assert_eq!(ping.replies[0].mime.as_deref(), Some("text/plain"));
    assert!(needs(ping, &Scheme::Header("X-Api-Key".to_owned())));
    assert_eq!(statuses(op(&found, "ANY", "/old")), [301]);
    assert!(matches!(op(&found, "GET", "/").auth, Auth::None));
}

#[test]
fn lumen_groups() {
    let found = read(
        &[
            (
                "bootstrap/app.php",
                r#"<?php
$app = new Laravel\Lumen\Application(dirname(__DIR__));
$app->router->group(['namespace' => 'App\Http\Controllers'], function ($router) {
    require __DIR__.'/../routes/web.php';
});
return $app;
"#,
            ),
            (
                "routes/web.php",
                r#"<?php
$router->get('/', function () use ($router) { return $router->app->version(); });
$router->group(['prefix' => 'admin'], function () use ($router) {
    $router->get('users/{id}', ['uses' => 'UserController@show', 'middleware' => 'auth.basic']);
});
"#,
            ),
        ],
        &Settings::default(),
    );
    assert_eq!(routes(&found), ["GET /", "GET /admin/users/{id}"]);
    let user = op(&found, "GET", "/admin/users/{id}");
    assert_eq!(user.handler, "UserController.show");
    assert!(needs(user, &Scheme::Basic));
}

#[test]
fn symfony_attributes_comments_and_settings() {
    let settings = Settings {
        routes: vec![(
            "config/routes.yaml".to_owned(),
            "all:\n  resource: ../src/Controller/\n  prefix: /api\nhome:\n  path: /\n  controller: App\\Controller\\Home::index\n  methods: GET\n".to_owned(),
        )],
        ..Settings::default()
    };
    let found = read(
        &[
            (
                "src/Controller/OrderController.php",
                r#"<?php
namespace App\Controller;
use Symfony\Component\Routing\Attribute\Route;
use Symfony\Component\HttpKernel\Attribute\{MapRequestPayload, MapQueryParameter};

class NewOrder { public function __construct(public readonly string $sku, public int $count = 1) {} }

#[Route('/orders', name: 'order_')]
class OrderController extends AbstractController
{
    #[Route('/{id<\d+>}', methods: ['GET'])]
    public function show(int $id, #[MapQueryParameter] ?string $lang): JsonResponse
    {
        if (!$id) { throw $this->createNotFoundException(); }
        return $this->json(['id' => $id, 'at' => 'x']);
    }
    #[Route('', methods: ['POST'])]
    #[IsGranted('ROLE_USER')]
    public function add(#[MapRequestPayload] NewOrder $order): JsonResponse
    {
        return new JsonResponse(['ok' => true], Response::HTTP_CREATED);
    }
}
"#,
            ),
            (
                "src/Controller/Home.php",
                r#"<?php
namespace App\Controller;
use Symfony\Component\Routing\Annotation\Route;
class Home extends AbstractController
{
    public function index() { return $this->render('home.html.twig'); }
    /**
     * The news.
     *
     * @Route("/news/{page}", name="news", methods={"GET","POST"}, requirements={"page"="\d+"})
     */
    public function news(Request $request) {
        $q = $request->query->get('q');
        return new Response('x', 200, ['Content-Type' => 'text/plain']);
    }
}
"#,
            ),
        ],
        &settings,
    );
    assert_eq!(
        routes(&found),
        [
            "GET /",
            "GET /api/news/{page}",
            "GET /api/orders/{id}",
            "POST /api/news/{page}",
            "POST /api/orders",
        ]
    );
    let show = op(&found, "GET", "/api/orders/{id}");
    assert_eq!(params(show), ["path:id", "query:lang?"]);
    assert_eq!(show.params[0].schema["type"], "integer");
    assert_eq!(statuses(show), [200, 404]);
    let add = op(&found, "POST", "/api/orders");
    assert_eq!(fields(&found, add), ["count", "sku"]);
    assert_eq!(statuses(add), [201, 422]);
    assert!(matches!(add.auth, Auth::Unknown));
    let news = op(&found, "GET", "/api/news/{page}");
    assert_eq!(news.summary.as_deref(), Some("The news"));
    assert_eq!(params(news), ["path:page", "query:q?"]);
}

#[test]
fn slim_groups_and_files() {
    let found = read(
        &[
            (
                "public/index.php",
                r#"<?php
use Slim\Factory\AppFactory;
$app = AppFactory::create();
$app->setBasePath('/v1');
(require __DIR__ . '/../app/routes.php')($app);
$app->run();
"#,
            ),
            (
                "app/routes.php",
                r#"<?php
use Slim\App;
use Slim\Interfaces\RouteCollectorProxyInterface as Group;
return function (App $app) {
    $app->get('/news[/{year:[0-9]+}]', function ($request, $response, array $args) {
        $page = $request->getQueryParams()['page'] ?? 1;
        $response->getBody()->write(json_encode(['year' => 1]));
        return $response->withHeader('Content-Type', 'application/json')->withStatus(203);
    });
    $app->group('/users', function (Group $group) {
        $group->map(['PUT', 'DELETE'], '/{id}', \App\UserAction::class . ':change');
    })->add(new BearerAuth());
};
"#,
            ),
            (
                "src/UserAction.php",
                r#"<?php
namespace App;
use Slim\Psr7\Response;
class UserAction { public function change($request, $response, $args) { return $response->withStatus(204); } }
class BearerAuth { public function __invoke($request, $handler) {
    $h = $request->getHeaderLine('Authorization'); if (!str_starts_with($h, 'Bearer ')) { return new Response(401); }
    return $handler->handle($request);
} }
"#,
            ),
        ],
        &Settings::default(),
    );
    assert_eq!(
        routes(&found),
        [
            "DELETE /v1/users/{id}",
            "GET /v1/news",
            "GET /v1/news/{year}",
            "PUT /v1/users/{id}"
        ]
    );
    let news = op(&found, "GET", "/v1/news/{year}");
    assert_eq!(params(news), ["path:year", "query:page?"]);
    assert_eq!(statuses(news), [203]);
    assert_eq!(answer(&found, news, 203), ["year"]);
    let change = op(&found, "PUT", "/v1/users/{id}");
    assert_eq!(statuses(change), [204]);
    assert!(needs(change, &Scheme::Bearer));
}

#[test]
fn frameworks_nobody_listed_and_unknown_paths() {
    let found = read(
        &[
            (
                "index.php",
                r#"<?php
$router = new Tiny();
$router->post('/things/{id}', function ($id) { return 1; });
"#,
            ),
            (
                "routes/web.php",
                r#"<?php
use Illuminate\Support\Facades\Route;
Route::get($path, fn () => 'x');
"#,
            ),
        ],
        &Settings::default(),
    );
    assert_eq!(routes(&found), ["POST /things/{id}"]);
    assert_eq!(found.ops[0].framework, "generic");
    assert_eq!(found.needs_look.len(), 1);
    assert_eq!(found.needs_look[0].line, 3);
    assert_eq!(mime(&found.ops[0]), "");
}

/// The schema of one field of an answer in JSON.
fn part<'f>(found: &'f Found, o: &'f Op, status: i64, name: &str) -> &'f Value {
    let of = o
        .replies
        .iter()
        .find(|r| r.status == Some(status) && r.mime.as_deref() == Some("application/json"));
    let schema = of.and_then(|r| r.schema.as_ref()).unwrap_or(&Value::Null);
    let to = schema
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| r.rsplit('/').next());
    let schema = to
        .and_then(|n| found.components.schemas.get(n))
        .unwrap_or(schema);
    &schema["properties"][name]
}

/// The media types of the bodies that can be sent.
fn bodies(o: &Op) -> Vec<&str> {
    match &o.request {
        Request::Bodies { bodies, .. } => bodies.iter().map(|b| b.mime.as_str()).collect(),
        _ => Vec::new(),
    }
}

#[test]
fn laravel_hosts_words_and_answers() {
    let found = read(
        &[
            (
                "app/Providers/AppServiceProvider.php",
                r#"<?php
class AppServiceProvider { public function boot() { Route::resourceVerbs(['create' => 'nieuw', 'edit' => 'wijzig']); } }
"#,
            ),
            (
                "routes/web.php",
                r#"<?php
use App\Http\Controllers\LampController;
use Illuminate\Support\Facades\Route;
Route::domain('{shop}.lamps.example')->group(function () {
    Route::get('/open', fn (string $shop) => ['shop' => $shop]);
});
Route::resource('lamps', LampController::class)->only(['create', 'edit']);
Route::middleware('auth.basic')->group(function () {
    Route::get('/hidden', [LampController::class, 'glow']);
    Route::get('/shown', [LampController::class, 'glow'])->withoutMiddleware('auth.basic');
});
Route::post('/lamps/{lamp}/picture', [LampController::class, 'picture']);
Route::post('/lamps', [LampController::class, 'store']);
"#,
            ),
            (
                "app/Http/Controllers/LampController.php",
                r#"<?php
namespace App\Http\Controllers;
class LampController {
    private const USUAL = ['watts' => 40, 'dimmed' => false, 'tones' => ['warm']];
    public function glow() { return response()->json(array_merge(self::USUAL, ['label' => 'x'])); }
    public function picture(Request $request, string $lamp) {
        $file = $request->file('picture');
        return ['lamp' => $lamp, 'file' => $file->getClientOriginalName(), 'about' => $request->input('about')];
    }
    public function store(Request $request) {
        return response()->json(['watts' => $request->integer('watts'), 'next' => null], 201);
    }
}
"#,
            ),
        ],
        &Settings::default(),
    );
    let open = op(&found, "GET", "/open");
    assert_eq!(open.host.as_deref(), Some("{shop}.lamps.example"));
    assert_eq!(part(&found, open, 200, "shop")["type"], "string");
    op(&found, "GET", "/lamps/nieuw");
    op(&found, "GET", "/lamps/{lamp}/wijzig");
    assert!(needs(op(&found, "GET", "/hidden"), &Scheme::Basic));
    let shown = op(&found, "GET", "/shown");
    assert!(matches!(shown.auth, Auth::None));
    assert_eq!(
        answer(&found, shown, 200),
        ["dimmed", "label", "tones", "watts"]
    );
    assert_eq!(part(&found, shown, 200, "tones")["items"]["type"], "string");
    let picture = op(&found, "POST", "/lamps/{lamp}/picture");
    assert_eq!(bodies(picture), ["multipart/form-data"]);
    assert_eq!(fields(&found, picture), ["about", "picture"]);
    assert_eq!(part(&found, picture, 200, "file")["type"], "string");
    let store = op(&found, "POST", "/lamps");
    assert_eq!(
        bodies(store),
        ["application/json", "application/x-www-form-urlencoded"]
    );
    assert!(params(store).is_empty());
    assert_eq!(part(&found, store, 201, "watts")["type"], "integer");
}

#[test]
fn symfony_files_in_php_and_languages() {
    let found = read(
        &[
            (
                "config/routes/shop.php",
                r#"<?php
use App\Controller\KettleController;
use Symfony\Component\Routing\Loader\Configurator\RoutingConfigurator;

return static function (RoutingConfigurator $routes): void {
    $routes->add('kettles', '/kettles')->controller([KettleController::class, 'all'])->methods(['GET']);
    $routes->add('hook', getenv('KETTLE_HOOK'))->controller([KettleController::class, 'all']);
};
"#,
            ),
            (
                "src/Controller/KettleController.php",
                r#"<?php
namespace App\Controller;
use Symfony\Component\Routing\Attribute\Route;
class KettleController extends AbstractController {
    public function all(Request $request): JsonResponse {
        return $this->json(['page' => $request->query->getInt('page'), 'by' => $request->headers->get('X-By')]);
    }
    #[Route(['en' => '/care', 'nl' => '/zorg'], methods: ['GET'])]
    public function care(): Response { return new Response('x'); }
    #[Route('/parts/{!page}', defaults: ['page' => 1], requirements: ['page' => '\d+'], methods: ['GET'], host: 'parts.example')]
    public function parts(int $page): JsonResponse { return $this->json(['page' => $page]); }
}
"#,
            ),
        ],
        &Settings::default(),
    );
    assert_eq!(
        routes(&found),
        [
            "GET /care",
            "GET /kettles",
            "GET /parts/{page}",
            "GET /zorg"
        ]
    );
    let all = op(&found, "GET", "/kettles");
    assert_eq!(params(all), ["header:X-By?", "query:page?"]);
    assert_eq!(part(&found, all, 200, "page")["type"], "integer");
    assert_eq!(part(&found, all, 200, "by")["type"], "string");
    let parts = op(&found, "GET", "/parts/{page}");
    assert_eq!(parts.patterns["page"], "\\d+");
    assert_eq!(parts.host.as_deref(), Some("parts.example"));
    assert_eq!(found.needs_look.len(), 1);
}

#[test]
fn slim_fields_through_a_helper() {
    let found = read(
        &[(
            "app/routes.php",
            r#"<?php
use Slim\App;
class Jam {
    private const PLAIN = ['id' => 1, 'name' => 'Plum', 'cost' => 2.5];
    public function store(Request $request, Response $response): Response {
        $data = (array) $request->getParsedBody();
        if (empty($data['name'])) { throw new HttpBadRequestException($request, 'x'); }
        return $this->json($response, ['id' => 2, 'name' => $data['name'], 'cost' => $data['cost'] ?? 1.5] + self::PLAIN, 201);
    }
    private function json(Response $response, array $data, int $status = 200): Response {
        $response->getBody()->write(json_encode($data));
        return $response->withHeader('Content-Type', 'application/json')->withStatus($status);
    }
}
return function (App $app) { $app->post('/jams', [Jam::class, 'store']); };
"#,
        )],
        &Settings::default(),
    );
    let jams = op(&found, "POST", "/jams");
    assert_eq!(fields(&found, jams), ["cost", "name"]);
    // Whatever was sent comes back.
    assert_eq!(part(&found, jams, 201, "name"), &json!({}));
    assert_eq!(answer(&found, jams, 201), ["cost", "id", "name"]);
}

#[test]
fn laravel_resources_lists_and_attributes() {
    let found = read(
        &[
            (
                "bootstrap/app.php",
                "<?php\nreturn Application::configure()->withRouting(api: __DIR__.'/../routes/api.php')->create();\n",
            ),
            (
                "routes/api.php",
                r#"<?php
use App\Http\Controllers\BoatController;
use Illuminate\Support\Facades\Route;
Route::get('/boats', [BoatController::class, 'index']);
Route::get('/boats/{boat}', [BoatController::class, 'show']);
Route::get('/names', [BoatController::class, 'names']);
"#,
            ),
            (
                "app/Http/Controllers/BoatController.php",
                r#"<?php
namespace App\Http\Controllers;
use Illuminate\Routing\Attributes\Controllers\Middleware;
class BoatController {
    #[Middleware('auth:sanctum')]
    public function index() { return BoatResource::collection(Boat::all()); }
    public function show(Boat $boat) { return new BoatResource($boat); }
    public function names() {
        $out = [];
        foreach (Boat::all() as $boat) { $out[] = ['label' => $boat->name, 'berth' => $boat->berth]; }
        return response()->json($out);
    }
}
"#,
            ),
            (
                "app/Http/Resources/BoatResource.php",
                r#"<?php
namespace App\Http\Resources;
class BoatResource extends JsonResource {
    public function toArray($request) { return ['id' => $this->id, 'name' => $this->name, 'berth' => $this->berth]; }
}
"#,
            ),
            ("app/Models/Boat.php", "<?php\nnamespace App\\Models;\nclass Boat extends Model {}\n"),
        ],
        &Settings {
            migrations: vec![r#"<?php
return new class extends Migration {
    public function up() {
        Schema::create('boats', function (Blueprint $table) {
            $table->id();
            $table->string('name');
            $table->integer('berth')->nullable();
        });
    }
};
"#
            .to_owned()],
            ..Settings::default()
        },
    );
    let index = op(&found, "GET", "/api/boats");
    assert!(needs(index, &Scheme::Bearer));
    let show = op(&found, "GET", "/api/boats/{boat}");
    assert!(matches!(show.auth, Auth::None));
    let of = |found: &Found, v: &Value| {
        let to = v
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| r.rsplit('/').next());
        to.map_or(v.clone(), |n| found.components.schemas[n].clone())
    };
    let one = of(&found, part(&found, show, 200, "data"));
    assert_eq!(one["properties"]["id"]["type"], "integer");
    assert_eq!(one["properties"]["name"]["type"], "string");
    assert_eq!(one["properties"]["berth"]["nullable"], true);
    assert_eq!(part(&found, index, 200, "data")["type"], "array");
    let names = &op(&found, "GET", "/api/names").replies[0]
        .schema
        .clone()
        .unwrap();
    assert_eq!(names["type"], "array");
    let label = of(&found, &names["items"]);
    assert_eq!(label["properties"]["label"]["type"], "string");
    assert_eq!(label["properties"]["berth"]["type"], "integer");
}

#[test]
fn symfony_entities_from_a_repository() {
    let found = read(
        &[
            (
                "src/Entity/Stamp.php",
                r#"<?php
namespace App\Entity;
#[ORM\Entity(repositoryClass: StampRepository::class)]
class Stamp {
    #[ORM\Column] private ?int $id = null;
    #[ORM\Column(length: 80)] private ?string $land = null;
    #[ORM\Column(nullable: true)] private ?int $year = null;
    public function getId(): ?int { return $this->id; }
    public function getLand(): ?string { return $this->land; }
    public function getYear(): ?int { return $this->year; }
}
"#,
            ),
            (
                "src/Repository/StampRepository.php",
                r#"<?php
namespace App\Repository;
class StampRepository extends ServiceEntityRepository {
    public function __construct(ManagerRegistry $registry) { parent::__construct($registry, Stamp::class); }
}
"#,
            ),
            (
                "src/Controller/StampController.php",
                r#"<?php
namespace App\Controller;
use Symfony\Component\Routing\Attribute\Route;
class StampController extends AbstractController {
    public function __construct(private StampRepository $stamps) {}
    #[Route('/stamps', methods: ['GET'])]
    public function all(): JsonResponse {
        $out = [];
        foreach ($this->stamps->findAll() as $stamp) { $out[] = $this->shown($stamp); }
        return $this->json(['stamps' => $out]);
    }
    #[Route('/stamps/{id}', methods: ['GET'])]
    public function one(int $id): JsonResponse {
        $stamp = $this->stamps->find($id);
        if (!$stamp) { throw $this->createNotFoundException(); }
        return $this->json($this->shown($stamp));
    }
    private function shown(Stamp $stamp): array {
        return ['id' => $stamp->getId(), 'land' => $stamp->getLand(), 'year' => $stamp->getYear()];
    }
}
"#,
            ),
        ],
        &Settings::default(),
    );
    let one = op(&found, "GET", "/stamps/{id}");
    assert_eq!(statuses(one), [200, 404]);
    assert_eq!(part(&found, one, 200, "land")["type"], "string");
    assert_eq!(part(&found, one, 200, "year")["type"], "integer");
    assert_eq!(part(&found, one, 200, "year")["nullable"], true);
    let all = part(&found, op(&found, "GET", "/stamps"), 200, "stamps");
    assert_eq!(all["items"]["properties"]["id"]["type"], "integer");
}

#[test]
fn laravel_routes_from_a_list() {
    let found = read(
        &[
            (
                "bootstrap/app.php",
                r#"<?php
use Illuminate\Support\Facades\Route;
return Application::configure()->withRouting(
    using: static function (): void {
        Loader::load('shed');
        Route::middleware('api')->group(base_path('routes/tools.php'));
    },
)->create();
"#,
            ),
            (
                "app/Loader.php",
                r#"<?php
use Illuminate\Support\Facades\Route;
class Loader {
    public static function load(string $kind): void { Route::group([], base_path(sprintf('routes/%s.main.php', $kind))); }
}
"#,
            ),
            ("routes/shed.main.php", "<?php\nuse Illuminate\\Support\\Facades\\Route;\nRoute::get('shed', fn () => 'x');\n"),
            (
                "routes/tools.php",
                r#"<?php
use App\Http\Controllers\{SawController, FileController};
use Illuminate\Support\Arr;
use Illuminate\Support\Facades\Route;

$tools = ['saw' => SawController::class, 'file' => FileController::class];
$locks = ['saw' => 'saw.open'];

Route::prefix('bench')->middleware([First::class])->group(static function () use ($tools, $locks): void {
    foreach ($tools as $tool => $controller) {
        Route::match(['get', 'post'], "{$tool}{end?}", $controller)
            ->where('end', '\.old')
            ->middleware(Arr::wrap($locks[$tool] ?? []));
    }
});
"#,
            ),
        ],
        &Settings::default(),
    );
    let bench = [
        "/bench/file",
        "/bench/file{end}",
        "/bench/saw",
        "/bench/saw{end}",
    ];
    let mut want: Vec<String> = bench
        .iter()
        .flat_map(|p| [format!("GET {p}"), format!("POST {p}")])
        .collect();
    want.push("GET /shed".to_owned());
    want.sort();
    assert_eq!(routes(&found), want);
}

#[test]
fn slim_base_path_of_the_server() {
    let app = r#"<?php
use Slim\Factory\AppFactory;
$app = AppFactory::create();
require __DIR__ . '/routes.php';
if (!empty(MY_BASE)) { $app->setBasePath(MY_BASE); }
$app->run();
"#;
    let own = r#"<?php
use Slim\Routing\RouteCollectorProxy;
$app->get('/top', fn ($q, $r) => $r);
$app->group('/v1', function (RouteCollectorProxy $group) { $group->Get('/in', fn ($q, $r) => $r); });
"#;
    let found = read(
        &[("app.php", app), ("routes.php", own)],
        &Settings::default(),
    );
    assert_eq!(routes(&found), ["GET /top", "GET /v1/in"]);
    assert_eq!(looks(&found), ["app.php:5 MY_BASE"]);
}

#[test]
fn symfony_routes_taken_in_twice() {
    let controller = |name: &str, path: &str| {
        format!("<?php\nuse Symfony\\Component\\Routing\\Attribute\\Route;\nuse OpenApi\\Attributes as Told;\nclass {name} {{\n  #[Told\\Get(path: '/told')]\n  #[Route('{path}', methods: ['GET'])]\n  public function show() {{}}\n}}\n")
    };
    let kernel = r#"<?php
use Symfony\Component\Routing\Loader\Configurator\RoutingConfigurator;
class Kernel extends BaseKernel {
    private function configureRoutes(RoutingConfigurator $routes): void {
        $dir = $this->getConfigDir();
        $routes->import($dir . '/routes/' . $this->environment . '/*.yaml');
        $routes->import($dir . '/routes.yaml');
        foreach ($this->getBundles() as $bundle) { $routes->import($bundle->getPath() . '/routes' . self::ENDS); }
        $routes->import($this->getProjectDir() . '/src/Barn/')->prefix('/barn');
    }
}
"#;
    let settings = Settings {
        routes: vec![(
            "config/routes.yaml".to_owned(),
            "all:\n  resource: ../src/Controller/\n  prefix: /all\ninner:\n  resource: ../src/Controller/Inner/\n  \
             prefix: /inner\nagain:\n  resource: ../src/Controller/Inner/\n  prefix: /again\n  name_prefix: again_\n"
                .to_owned(),
        )],
        ..Settings::default()
    };
    let (outer, inner, barn) = (
        controller("Outer", "/o"),
        controller("Inner", "/i"),
        controller("Barn", "/b"),
    );
    let files = [
        ("src/Kernel.php", kernel),
        ("src/Controller/Outer.php", &outer),
        ("src/Controller/Inner/Inner.php", &inner),
        ("src/Barn/Barn.php", &barn),
    ];
    let found = read(&files, &settings);
    // The second one has the same names as the first, so it takes their place.
    assert_eq!(
        routes(&found),
        ["GET /again/i", "GET /all/o", "GET /barn/b", "GET /inner/i"]
    );
    assert_eq!(
        looks(&found),
        ["src/Kernel.php:8 $bundle.getPath() + \"/routes\" + self.ENDS"]
    );
}

#[test]
fn laravel_logins_of_the_package() {
    let web = r#"<?php
use Illuminate\Support\Facades\{Auth, Broadcast, Route};
Route::prefix('staff')->group(function () { Auth::routes(['register' => false, 'verify' => true]); });
Route::resetPassword();
Broadcast::routes();
"#;
    let found = read(&[("routes/web.php", web)], &Settings::default());
    let want = [
        "GET /broadcasting/auth",
        "GET /password/reset",
        "GET /password/reset/{token}",
        "GET /staff/email/verify",
        "GET /staff/email/verify/{id}/{hash}",
        "GET /staff/login",
        "GET /staff/password/reset",
        "GET /staff/password/reset/{token}",
        "POST /broadcasting/auth",
        "POST /password/email",
        "POST /password/reset",
        "POST /staff/email/resend",
        "POST /staff/login",
        "POST /staff/logout",
        "POST /staff/password/email",
        "POST /staff/password/reset",
    ];
    assert_eq!(routes(&found), want);
    assert_eq!(looks(&found), Vec::<String>::new());
}

#[test]
fn symfony_bundles_and_xml() {
    let root = "app:\n  resource: '@ShopBundle/Resources/config/routes.yml'\n  prefix: /shop\n\
        logs:\n  resource: '@ShopBundle/Resources/config/logs.xml'\n  prefix: /logs\n\
        far:\n  resource: '@FarBundle/Resources/config/routes.yml'\n\
        auto:\n  resource: App\\Pens\n  type: rest\n";
    let shop = "old:\n  pattern: /old/{id}\n  defaults: { _controller: 'ShopBundle:Pen:show' }\n  requirements: { _method: POST }\n\
        more:\n  resource: routes/*.yml\n  prefix: /more\n";
    let more = "caps:\n  path: /caps\n  controller: caps::all\n  methods: PUT\n";
    let logs = "<routes><route id=\"a\" path=\"/a\" methods=\"GET|PATCH\" controller=\"a::b\"/>\
        <import resource=\"deep.xml\" prefix=\"/deep\"/></routes>";
    let deep = "<routes><route id=\"b\" path=\"/b\" methods=\"GET\"/></routes>";
    let at = "src/Shop/Resources/config";
    let settings = Settings {
        routes: vec![
            ("app/config/routing.yml".to_owned(), root.to_owned()),
            (format!("{at}/routes.yml"), shop.to_owned()),
            (format!("{at}/routes/more.yml"), more.to_owned()),
            (format!("{at}/logs.xml"), logs.to_owned()),
            (format!("{at}/deep.xml"), deep.to_owned()),
        ],
        ..Settings::default()
    };
    let bundle = "<?php\nnamespace Shop;\nuse Symfony\\Component\\HttpKernel\\Bundle\\Bundle;\nclass ShopBundle extends Bundle {}";
    let found = read(&[("src/Shop/ShopBundle.php", bundle)], &settings);
    assert_eq!(
        routes(&found),
        [
            "GET /logs/a",
            "GET /logs/deep/b",
            "PATCH /logs/a",
            "POST /shop/old/{id}",
            "PUT /shop/more/caps"
        ]
    );
    assert_eq!(
        looks(&found),
        [
            "app/config/routing.yml:7 @FarBundle/Resources/config/routes.yml",
            "app/config/routing.yml:9 @App\\Pens rest"
        ]
    );
}

#[test]
fn symfony_routes_of_parents_and_constants() {
    let code = r#"<?php
namespace App\Controller;
use Symfony\Component\Routing\Attribute\Route;
final class Paths { public const ONE = '/one'; public const ALL = self::ONE.'/all'; }
trait Counts { #[Route('/count', methods: ['GET'])] public function count() {} }
abstract class Lists {
    #[Route('/list', methods: ['GET'])] public function all() {}
    #[Route('/gone', methods: ['GET'])] public function gone() {}
}
#[Route('/pens')]
class Pens extends Lists {
    use Counts;
    #[Route('/last', methods: ['GET'])] public function gone() {}
}
#[Route(Paths::ALL)]
class Caps extends Lists {}
"#;
    let found = read(&[("src/Controller/Pens.php", code)], &Settings::default());
    assert_eq!(
        routes(&found),
        [
            "GET /one/all/gone",
            "GET /one/all/list",
            "GET /pens/count",
            "GET /pens/last",
            "GET /pens/list"
        ]
    );
}

#[test]
fn resources_of_api_platform() {
    let settings = Settings {
        routes: vec![(
            "config/routes/api.yaml".to_owned(),
            "api:\n  resource: .\n  type: api_platform\n  prefix: /api\n".to_owned(),
        )],
        resources: vec![(
            "config/api_platform/box.xml".to_owned(),
            "<resources><resource class=\"App\\Box\"><itemOperations>\
             <itemOperation name=\"get\"/></itemOperations><collectionOperations/>\
             </resource></resources>"
                .to_owned(),
        )],
        composer: r#"{"require": {"api-platform/core": "^4.0"}}"#.to_owned(),
        ..Settings::default()
    };
    let code = r#"<?php
namespace App\Entity;
use ApiPlatform\Metadata\{ApiResource, Get, GetCollection, Post};
use Doctrine\ORM\Mapping as ORM;
#[ApiResource]
class PenCap { #[ORM\Id] public int $code; }
#[ApiResource(operations: [new Get(), new Post(uriTemplate: '/ink/{id}/fill{._format}')], routePrefix: '/v1')]
#[ApiResource(uriTemplate: '/pens/{pen}/inks')]
#[GetCollection]
class Ink { public int $id; }
"#;
    let found = read(&[("src/Entity/Pens.php", code)], &settings);
    assert_eq!(
        routes(&found),
        [
            "DELETE /api/pen_caps/{code}",
            "GET /api/boxes/{id}",
            "GET /api/pen_caps",
            "GET /api/pen_caps/{code}",
            "GET /api/pens/{pen}/inks",
            "GET /api/v1/inks/{id}",
            "PATCH /api/pen_caps/{code}",
            "POST /api/pen_caps",
            "POST /api/v1/ink/{id}/fill"
        ]
    );
    assert_eq!(statuses(op(&found, "POST", "/api/pen_caps")), [201]);
}

#[test]
fn slim_apps_in_classes() {
    let code = r#"<?php
use Slim\App as Slim3;
use Slim\Factory\AppFactory;
class PenRoutes { public function __invoke($app) { $app->get('/pens', H::class); } }
class CapRoutes { public function add($app) { $app->get('/caps', H::class); } }
class Shop {
    private Slim3 $app;
    private array $parts = [CapRoutes::class];
    public function __construct() {
        $this->app = AppFactory::create();
        (new PenRoutes)($this->app);
        foreach ($this->parts as $part) { $this->app->group('/more', fn ($g) => (new $part())->add($g)); }
    }
}
class Old extends \Slim\App {
    public function __construct() { parent::__construct(); $this->get('/old', H::class); }
}
(new Shop())->run();
(new Old())->run();
"#;
    let found = read(&[("index.php", code)], &Settings::default());
    assert_eq!(routes(&found), ["GET /more/caps", "GET /old", "GET /pens"]);
}

#[test]
fn slim_methods_from_a_table() {
    let code = r#"<?php
$app = \Slim\Factory\AppFactory::create();
$all = ['/a' => ['GET', 'A:a'], '/b' => ['PUT', 'A:b']];
foreach ($all as $path => [$method, $handler]) { $app->map([$method], $path, $handler); }
$app->map([$argv[1]], '/c', 'A:c');
$app->map('/d(/:id)', 'd')->via('GET');
"#;
    let found = read(&[("index.php", code)], &Settings::default());
    assert_eq!(
        routes(&found),
        ["GET /a", "GET /d", "GET /d/{id}", "PUT /b"]
    );
    assert_eq!(looks(&found), ["index.php:5 /c"]);
}

#[test]
fn symfony_kernel_with_a_variable_root() {
    let kernel = r#"<?php
namespace App;
use Symfony\Component\Routing\Loader\Configurator\RoutingConfigurator;
class Kernel extends BaseKernel {
    protected function configureRoutes(RoutingConfigurator $routes): void {
        $root = $this->getProjectDir();
        $routes->import($root.'/config/{pen_routes}/*.yaml');
    }
}
"#;
    // The second entry is no YAML at all, the third only for Symfony.
    let pens = "pens:\n  path: /pens\n  controller: a::b\n  methods: [GET]\n\
        odd:\n  path: [\n\
        one:\n  path: '/pens/{ink}'\n  defaults: { ink: -, }\n  controller: a::c\n  methods: [PUT]\n";
    let settings = Settings {
        routes: vec![("config/pen_routes/pens.yaml".to_owned(), pens.to_owned())],
        ..Settings::default()
    };
    let found = read(&[("src/Kernel.php", kernel)], &settings);
    assert_eq!(routes(&found), ["GET /pens", "PUT /pens/{ink}"]);
    assert!(found.ops.iter().any(|o| o.path == "/pens/{ink?}"));
    assert_eq!(looks(&found), ["config/pen_routes/pens.yaml:5 "]);
}

#[test]
fn slim_app_kept_by_its_class_and_made_names() {
    let code = r#"<?php
namespace Shop;
use Slim\Factory\AppFactory;
class App {
    public static $slim;
    public function __construct() {
        $slim = AppFactory::create();
        self::$slim = $slim;
        $slim->getContainer()->get('/kept');
        new Pens();
    }
}
class Pens {
    public function __construct() {
        App::$slim->group('/api', function () {
            foreach ([Box::class, Cap::class] as $class) {
                $parts = explode('\\', $class);
                $name = strtolower(end($parts));
                App::$slim->get("/{$name}s/{{$name}_id:\d+}", $class . ':one');
            }
        });
    }
}
new App();
"#;
    let found = read(&[("index.php", code)], &Settings::default());
    assert_eq!(
        routes(&found),
        ["GET /api/boxs/{box_id}", "GET /api/caps/{cap_id}"]
    );
}

#[test]
fn laravel_files_looked_for() {
    let api = r#"<?php
use Illuminate\Support\Facades\Route;
Route::prefix('v1')->group(function () {
    foreach (glob(__DIR__ . '/v1/*.php') as $file) { require $file; }
});
Route::prefix('more')->group(function () {
    foreach (File::allFiles(base_path('routes/parts')) as $file) { require $file->getPathname(); }
});
foreach (Finder::create()->files()->in(__DIR__ . '/named')->name('*.php') as $file) {
    Route::prefix($file->getBasename('.php'))->group($file->getRealPath());
}
"#;
    let provider = r#"<?php
use Illuminate\Support\Facades\Route;
class ShopServiceProvider extends ServiceProvider {
    public function boot() {
        Route::group(['prefix' => 'shop'], function () { $this->loadRoutesFrom(__DIR__ . '/../routes/shop.php'); });
    }
}
"#;
    let one = |path: &str| {
        format!(
            "<?php\nuse Illuminate\\Support\\Facades\\Route;\nRoute::get('{path}', 'Pens@all');"
        )
    };
    let found = read(
        &[
            ("routes/api.php", api),
            ("routes/v1/pens.php", &one("pens")),
            ("routes/v1/deep/inks.php", &one("inks")),
            ("routes/parts/a/caps.php", &one("caps")),
            ("routes/named/lids.php", &one("all")),
            ("pack/src/ShopServiceProvider.php", provider),
            ("pack/routes/shop.php", &one("bags")),
        ],
        &Settings::default(),
    );
    assert_eq!(
        routes(&found),
        [
            "GET /inks",
            "GET /lids/all",
            "GET /more/caps",
            "GET /shop/bags",
            "GET /v1/pens"
        ]
    );
}

#[test]
fn laravel_words_of_the_program_and_other_routers() {
    let web = r#"<?php
use Illuminate\Support\Facades\Route;
Route::macro('both', function ($name, $class) {
    Route::get($name, [$class, 'index']);
    $this->post($name, [$class, 'store']);
});
Route::prefix('my')->both('pens', Pens::class);
Route::softDeletableResources(['caps' => 'Caps']);
"#;
    let api = r#"<?php
$api = app('Dingo\Api\Routing\Router');
$api->version('v1', ['prefix' => 'api'], function ($api) {
    $api->get('inks', 'Inks@all');
    $api->resource('lids', 'Lids', ['only' => ['index', 'create']]);
});
"#;
    let found = read(
        &[("routes/web.php", web), ("routes/api.php", api)],
        &Settings::default(),
    );
    let all = routes(&found);
    let rest: Vec<&str> = all
        .iter()
        .map(String::as_str)
        .filter(|r| !r.contains("caps"))
        .collect();
    assert_eq!(all.len() - rest.len(), 8);
    assert_eq!(
        rest,
        [
            "GET /api/inks",
            "GET /api/lids",
            "GET /my/pens",
            "POST /my/pens"
        ]
    );
    assert_eq!(looks(&found), ["routes/api.php:3 API_PREFIX"]);
}

#[test]
fn laravel_routes_on_controllers() {
    let code = r#"<?php
namespace App\Http\Controllers;
use Spatie\RouteAttributes\Attributes\Any;
use Spatie\RouteAttributes\Attributes\Get;
use Spatie\RouteAttributes\Attributes\Prefix;
use Spatie\RouteAttributes\Attributes\Resource;
use Spatie\RouteAttributes\Attributes\Route;
#[Prefix('my')]
class Pens {
    #[Get('pens', name: 'pens')]
    public function all() {}
    #[Route(['put', 'patch'], 'pens/{id}')]
    public function change($id) {}
}
#[Resource('caps', apiResource: true, except: 'destroy', only: ['index', 'show'])]
class Caps { public function index() {} }
#[Get('one')]
class One { public function __invoke() {} }
"#;
    let settings =
        "<?php return ['directories' => [app_path('Http/Controllers') => ['prefix' => 'api']]];";
    let found = read(
        &[
            ("app/Http/Controllers/Pens.php", code),
            ("config/route-attributes.php", settings),
        ],
        &Settings::default(),
    );
    assert_eq!(
        routes(&found),
        [
            "GET /api/caps",
            "GET /api/caps/{cap}",
            "GET /api/my/pens",
            "GET /api/one",
            "PATCH /api/my/pens/{id}",
            "PUT /api/my/pens/{id}"
        ]
    );
}

#[test]
fn routes_named_by_methods_and_methods_named_by_values() {
    let routes_file = r#"<?php
use Illuminate\Support\Facades\Route;
Route::group(['prefix' => 'shop'], function () { Route::controller('pens', 'PenController'); });
Route::controllers(['gone' => 'GoneController']);
"#;
    let class = r#"<?php
namespace App\Http\Controllers;
class PenController extends Controller {
    public function getIndex() {}
    public function postNewCap(Request $request) {}
    public function getShowItem($id, $lang = 'en') {}
    protected function getSecret() {}
    public function helper() {}
}
"#;
    let found = read(
        &[
            ("app/Http/routes.php", routes_file),
            ("app/Http/Controllers/PenController.php", class),
        ],
        &Settings::default(),
    );
    assert_eq!(
        routes(&found),
        [
            "GET /shop/pens",
            "GET /shop/pens/index",
            "GET /shop/pens/show-item/{id}/{lang}",
            "POST /shop/pens/new-cap"
        ]
    );
    assert!(found.ops.iter().any(|o| o.path.ends_with("/{lang?}")));
    assert_eq!(found.needs_look[0].text, "GoneController");

    let main = r#"<?php
use Slim\Factory\AppFactory;
$app = AppFactory::create();
foreach ([['get', '/pens'], ['post', '/caps']] as [$verb, $path]) { $app->$verb($path, Pens::class); }
$app->{'delete'}('/inks', Pens::class);
$app->$unknown('/lost', Pens::class);
$app->run();
"#;
    let found = read(&[("public/index.php", main)], &Settings::default());
    assert_eq!(routes(&found), ["DELETE /inks", "GET /pens", "POST /caps"]);
    assert_eq!(found.needs_look.len(), 1);
}
