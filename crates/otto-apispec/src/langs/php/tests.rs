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
    let of = o.replies.iter().find(|r| r.status == Some(status) && r.mime.as_deref() == Some("application/json"));
    let schema = of.and_then(|r| r.schema.as_ref()).unwrap_or(&Value::Null);
    let to = schema.get("$ref").and_then(Value::as_str).and_then(|r| r.rsplit('/').next());
    let schema = to.and_then(|n| found.components.schemas.get(n)).unwrap_or(schema);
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
    assert_eq!(answer(&found, shown, 200), ["dimmed", "label", "tones", "watts"]);
    assert_eq!(part(&found, shown, 200, "tones")["items"]["type"], "string");
    let picture = op(&found, "POST", "/lamps/{lamp}/picture");
    assert_eq!(bodies(picture), ["multipart/form-data"]);
    assert_eq!(fields(&found, picture), ["about", "picture"]);
    assert_eq!(part(&found, picture, 200, "file")["type"], "string");
    let store = op(&found, "POST", "/lamps");
    assert_eq!(bodies(store), ["application/json", "application/x-www-form-urlencoded"]);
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
        ["GET /care", "GET /kettles", "GET /parts/{page}", "GET /zorg"]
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
        let to = v.get("$ref").and_then(Value::as_str).and_then(|r| r.rsplit('/').next());
        to.map_or(v.clone(), |n| found.components.schemas[n].clone())
    };
    let one = of(&found, part(&found, show, 200, "data"));
    assert_eq!(one["properties"]["id"]["type"], "integer");
    assert_eq!(one["properties"]["name"]["type"], "string");
    assert_eq!(one["properties"]["berth"]["nullable"], true);
    assert_eq!(part(&found, index, 200, "data")["type"], "array");
    let names = &op(&found, "GET", "/api/names").replies[0].schema.clone().unwrap();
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
