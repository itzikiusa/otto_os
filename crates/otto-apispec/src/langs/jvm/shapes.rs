//! Small programs with the shapes that public projects gave their routes.

use crate::langs::oo::testing::*;

#[test]
fn routes_in_a_block_for_the_parent() {
    // The routes are a lambda the class below hands to its parent, and the
    // objects come from injection.
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r#"
package a

import io.vertx.core.AbstractVerticle
import io.vertx.core.Vertx
import io.vertx.ext.web.Router
import javax.inject.Inject

abstract class Section(val routes: Router.() -> Unit) {
    abstract val router: Router
    fun build(): Router = router.apply { routes() }
}

class Kayaks @Inject constructor(override val router: Router) : Section({
    get("/").handler { it.response().end("x") }
    delete("/:id").handler { it.response().end() }
})

class Start @Inject constructor(override val router: Router, val kayaks: Kayaks) : Section({
    get("/up").handler { it.response().end("x") }
    mountSubRouter("/kayaks", kayaks.build())
})

@dagger.Module
class Parts(val vertx: Vertx) {
    @Provides fun router(): Router = Router.router(vertx)
}

class Main @Inject constructor(val start: Start) : AbstractVerticle() {
    override fun start() {
        val router = start.build()
        vertx.createHttpServer().requestHandler { router.accept(it) }.listen(8080)
    }
}
"#,
    )]);
    assert_eq!(
        api.lines(),
        ["DELETE /kayaks/{id}", "GET /kayaks/", "GET /up"]
    );
}

#[test]
fn classes_with_annotations_in_the_first_jooby() {
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r#"
package a

import org.jooby.Jooby.run
import org.jooby.Kooby
import org.jooby.RequestLogger
import org.jooby.mvc.*

class App : Kooby({
    use("*", RequestLogger())
    use(Drums::class)
    get("/up") { "x" }
})

@Path("/drums")
class Drums {
    @GET fun all(): List<String> = listOf()
    @PUT @Path("/:id") fun tune(id: Long, @Body drum: Drum): Drum = drum
}

data class Drum(val name: String)

fun main(args: Array<String>) {
    run(::App, args)
}
"#,
    )]);
    assert_eq!(api.lines(), ["GET /drums", "GET /up", "PUT /drums/{id}"]);
    assert_eq!(params(api.op("PUT /drums/{id}")), ["path id integer!"]);
}

#[test]
fn an_own_function_that_looks_the_class_up() {
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r#"
package a

import io.jooby.annotation.*
import io.jooby.kt.Kooby
import io.jooby.kt.runApp

inline fun <reified T : Any> Kooby.mvc() = require<T>().also { mvc(it) }

@Path("/reeds")
class Reeds {
    @GET fun all(): List<String> = listOf()
    @POST fun add(): String = "x"
}

fun main(args: Array<String>) {
    runApp(args) {
        coroutine {
            mvc<Reeds>()
            get("/up") { "x" }
        }
    }
}
"#,
    )]);
    assert_eq!(api.lines(), ["GET /reeds", "GET /up", "POST /reeds"]);
}

#[test]
fn controllers_of_hexagon_below_a_context_path() {
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r#"
package a

import com.hexagonkt.http.handlers.*
import com.hexagonkt.http.server.*
import com.hexagonkt.http.server.netty.NettyServerAdapter

class Flutes : HttpController {
    override val handler = path {
        get("/new") { ok("x") }
        path("/(?!new)(?<key>[^/]+?)") {
            get { ok("x") }
        }
    }
}

class Api(private val flutes: HttpHandler) : HttpController {
    override val handler by lazy {
        path {
            filter("*") { next() }
            path("/flutes", flutes)
        }
    }
}

class Service {
    private val settings = HttpServerSettings(address, 8080, "/api")
    private val flutes = Flutes()
    private val router: HttpHandler by lazy { Api(flutes) }
    val server: HttpServer by lazy { HttpServer(NettyServerAdapter(), router, settings) }
    fun start() { server.start() }
}

val service by lazy { Service() }

fun main() {
    service.start()
}
"#,
    )]);
    assert_eq!(
        api.lines(),
        ["GET /api/flutes/new", "GET /api/flutes/{key}"]
    );
}

#[test]
fn a_router_in_scala_included_by_play() {
    let api = java(&[
        (
            "conf/routes",
            "GET  /up  controllers.Home.up\n->  /v1/looms  loom.LoomRouter\n->  /gone  loom.Missing\n",
        ),
        (
            "app/loom/LoomRouter.scala",
            r#"
package loom

import play.api.routing.SimpleRouter
import play.api.routing.sird._

class LoomRouter @Inject()(looms: LoomController) extends SimpleRouter {
  override def routes: Routes = {
    case GET(p"/" ? q_o"page=${int(page)}") => looms.all(page)
    // case GET(p"/old") => looms.old
    case POST(p"/") =>
      looms.add
    case GET(p"/${long(id)}") => looms.one(id)
    case GET(p"/files/$path*") => looms.file(path)
  }
}

class Other extends SimpleRouter {
  def routes = { case GET(p"/other") => action }
}
"#,
        ),
    ]);
    assert_eq!(
        api.lines(),
        [
            "GET /up",
            "GET /v1/looms",
            "GET /v1/looms/files/{path}",
            "GET /v1/looms/{id}",
            "POST /v1/looms"
        ]
    );
    let all = api.op("GET /v1/looms");
    assert_eq!(params(all), ["query page integer"]);
    assert_eq!(params(api.op("GET /v1/looms/{id}")), ["path id integer!"]);
    assert_eq!(api.needs(), ["conf/routes:3"]);
}

#[test]
fn names_of_parameters_with_a_dash() {
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r#"
package a

import io.javalin.Javalin
import io.javalin.apibuilder.ApiBuilder.*

fun main() {
    val app = Javalin.create().start(7000)
    app.routes {
        get("/oars/:oar-id") { ctx -> ctx.json(ctx.pathParam("oar-id").toInt()) }
    }
}
"#,
    )]);
    assert_eq!(api.lines(), ["GET /oars/{oar-id}"]);
    assert_eq!(
        params(api.op("GET /oars/{oar-id}")),
        ["path oar-id integer!"]
    );
}

#[test]
fn a_context_path_from_the_settings() {
    let app = |key: &str| {
        format!(
            r#"
package a

import io.javalin.Javalin
import org.koin.standalone.KoinComponent
import org.koin.standalone.getProperty

class App : KoinComponent {{
    fun start() {{
        val app = Javalin.create {{ config ->
            config.apply {{ contextPath = getProperty("{key}") }}
        }}
        app.get("/sails") {{ it.result("x") }}
        app.start(getProperty("port") as Int)
    }}
}}

fun main() {{ App().start() }}
"#
        )
    };
    let read = |key: &str| {
        java(&[
            ("src/main/kotlin/a/App.kt", app(key).as_str()),
            (
                "src/main/resources/koin.properties",
                "port=7000\nroot=/v2\n",
            ),
        ])
    };
    assert_eq!(read("root").lines(), ["GET /v2/sails"]);
    // Without the setting the front part is left out, and that is said.
    let api = read("other");
    assert_eq!(api.lines(), ["GET /sails"]);
    assert_eq!(api.needs().len(), 1);
}

#[test]
fn routers_collected_from_all_beans_of_a_type() {
    let part = |name: &str, version: &str, path: &str| {
        format!(
            r#"
package a;
import org.springdoc.webflux.core.fn.SpringdocRouteBuilder;
import org.springframework.web.reactive.function.server.*;

@Component
class {name} implements Part {{
    public Version version() {{ return {version}; }}
    public RouterFunction<ServerResponse> routes() {{
        return SpringdocRouteBuilder.route()
            .GET("{path}", this::all, ops -> ops.operationId("x").tag("y"))
            .POST("{path}", accept(MediaType.APPLICATION_JSON), this::all, ops -> ops.tag("y"))
            .build();
    }}
    private Mono<ServerResponse> all(ServerRequest request) {{ return ServerResponse.ok().build(); }}
}}
"#
        )
    };
    let api = java(&[
        (
            "src/main/java/a/Parts.java",
            r#"
package a;
import java.util.*;
import org.springdoc.webflux.core.fn.SpringdocRouteBuilder;
import org.springframework.context.ApplicationContext;
import org.springframework.context.annotation.*;
import org.springframework.web.reactive.function.server.*;

interface Part {
    RouterFunction<ServerResponse> routes();
    Version version();
}

record Version(String group, String number) {
    static Version parse(String text) {
        var parts = text.split("/");
        return switch (parts.length) {
            case 1 -> new Version("", text);
            case 2 -> new Version(parts[0], parts[1]);
            default -> throw new IllegalArgumentException(text);
        };
    }
    @Override public String toString() {
        return StringUtils.hasText(group) ? group + "/" + number : number;
    }
}

class PartsBuilder {
    private final Map<Version, List<RouterFunction<ServerResponse>>> byVersion;
    PartsBuilder() { byVersion = new HashMap<>(); }
    PartsBuilder add(Part part) {
        byVersion.computeIfAbsent(part.version(), v -> new LinkedList<>()).add(part.routes());
        return this;
    }
    RouterFunction<ServerResponse> build() {
        SpringdocRouteBuilder builder = SpringdocRouteBuilder.route();
        byVersion.forEach((version, routers) -> builder.nest(
            RequestPredicates.path("/parts/" + version),
            () -> routers.stream().reduce(RouterFunction::and).orElse(null)));
        if (byVersion.isEmpty()) {
            return request -> Mono.empty();
        }
        return builder.build();
    }
}

@Configuration
class Setup {
    @Bean RouterFunction<ServerResponse> parts(ApplicationContext context) {
        var builder = new PartsBuilder();
        context.getBeansOfType(Part.class).values().forEach(builder::add);
        return builder.build();
    }
}
"#,
        ),
        (
            "src/main/java/a/Cogs.java",
            &part("Cogs", "Version.parse(\"mill/v1\")", "/cogs"),
        ),
        (
            "src/main/java/a/Belts.java",
            &part("Belts", "Version.parse(\"mill/v1\")", "/belts"),
        ),
        (
            "src/main/java/a/Cranes.java",
            &part("Cranes", "new Version(\"\", \"v2\")", "/cranes"),
        ),
    ]);
    assert_eq!(
        api.lines(),
        [
            "GET /parts/mill/v1/belts",
            "GET /parts/mill/v1/cogs",
            "GET /parts/v2/cranes",
            "POST /parts/mill/v1/belts",
            "POST /parts/mill/v1/cogs",
            "POST /parts/v2/cranes",
        ]
    );
    assert!(api.needs().is_empty());
}

#[test]
fn routes_registered_from_a_list() {
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r#"
package a

import io.javalin.Javalin
import io.javalin.http.Handler

object Registry {
    private val gets = mutableMapOf<String, Handler>()
    val parts = mutableListOf<Part>()
    fun get(path: String, handler: Handler) { gets[path] = handler }
    fun install(app: Javalin) {
        for ((path, handler) in gets) app.get(path, handler)
        parts.forEach { it.add(app) }
    }
}

interface Part { fun add(app: Javalin) }
class Valves : Part { override fun add(app: Javalin) { app.post("/valves") { it.result("x") } } }

fun main() {
    val app = Javalin.create()
    Registry.get("/pumps") { it.result("x") }
    Registry.get("/pipes") { it.result("x") }
    Registry.parts += Valves()
    Registry.install(app)
    app.start(7000)
}
"#,
    )]);
    assert_eq!(api.lines(), ["GET /pipes", "GET /pumps", "POST /valves"]);
}

#[test]
fn a_prefix_from_an_annotation_and_one_that_is_not_known() {
    let api = java(&[(
        "src/main/java/a/Looms.java",
        r#"
package a;
import org.springframework.context.annotation.*;
import org.springframework.web.servlet.function.*;

@interface Kind { String group() default "mill"; String version(); String[] tags() default {}; }

interface Thing {
    default String group() {
        final var kind = getClass().getAnnotation(Kind.class);
        if (kind == null) { return null; }
        return kind.group() + "/" + kind.version();
    }
}

@Kind(version = "v3")
class Loom implements Thing {}

@Configuration
class Looms {
    private final Remote remote;
    @Bean RouterFunction<ServerResponse> known() {
        return RouterFunctions.route()
            .path("/k/" + new Loom().group(), b -> b.GET("/looms", r -> ServerResponse.ok().build()))
            .build();
    }
    @Bean RouterFunction<ServerResponse> unknown() {
        return RouterFunctions.route()
            .nest(RequestPredicates.path("/k/" + remote.load().name()), () ->
                RouterFunctions.route().GET("/reeds", r -> ServerResponse.ok().build()).build())
            .build();
    }
}
"#,
    )]);
    assert_eq!(api.lines(), ["GET /k/mill/v3/looms"]);
    assert_eq!(api.needs().len(), 1);
}

#[test]
fn a_route_below_a_value() {
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r##"
package a
import io.ktor.server.application.*
import io.ktor.server.response.*
import io.ktor.server.routing.*
fun Route.index() {
    val page = javaClass.getResource("/p.html")?.readText() ?: error("no page")
    val other = System.getenv("X") ?: throw IllegalStateException("x")
    get("/") { call.respondText(page) }
}
fun Application.module() { routing { index() } }
"##,
    )]);
    assert_eq!(api.lines(), ["GET /",]);
}

#[test]
fn accessors_and_routes_named_get() {
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r##"
package a
import io.ktor.server.application.*
import io.ktor.server.response.*
import io.ktor.server.routing.*
class Box { var size = 1
    get() = field + 1
    set(value) { field = value }
    val big: Boolean
        get() { return size > 3 }
    // text
    val third: Int get() = 3
}
fun Application.module() {
    routing {
        val a = Box()
        // a comment
        get("/a") { call.respondText("x") }
        val b by lazy { Box() }

        get { call.respondText("root") }
        route("/r") { val c = Box()
            get("/c") { call.respondText("x") }
            var d = a
                .other
            get("/{e}") { call.respondText("x") }
        }
        if (a.big)
            get("/f") { call.respondText("x") }
    }
}
"##,
    )]);
    assert_eq!(
        api.lines(),
        ["GET /", "GET /a", "GET /f", "GET /r/c", "GET /r/{e}",]
    );
}

#[test]
fn an_application_made_by_koin() {
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r##"
package a
import io.javalin.Javalin
import io.javalin.apibuilder.ApiBuilder.*
import org.koin.dsl.module
import org.koin.dsl.koinApplication
class Seeds { fun all(ctx: io.javalin.http.Context) { ctx.json("x") } }
class Paths(private val seeds: Seeds) {
    fun setUp(app: Javalin) { app.routes { path("/seeds") { get(seeds::all); post("/sow", seeds::all) } } }
}
val parts = module {
    single { Seeds() }
    single { Paths(get()) }
    single<Javalin> {
        Javalin.create { config -> config.contextPath = "/api" }.also { get<Paths>().setUp(it) }
    }
}
class App {
    private val app = koinApplication { modules(listOf(parts)) }
    private val javalin = app.koin.get<Javalin>()
    fun start() { javalin.start() }
}
fun main() { App().start() }
"##,
    )]);
    assert_eq!(api.lines(), ["GET /api/seeds", "POST /api/seeds/sow",]);
}

#[test]
fn a_page_with_all_routes() {
    let api = java(&[(
        "src/main/java/a/Main.java",
        r##"
package a;
import io.javalin.Javalin;
import io.javalin.core.util.RouteOverviewPlugin;
public class Main {
    public static void main(String[] args) {
        Javalin app = Javalin.create(config -> { config.registerPlugin(new RouteOverviewPlugin("/routes")); }).start(7000);
        app.get("/x", ctx -> ctx.result("x"));
    }
}
"##,
    )]);
    assert_eq!(api.lines(), ["GET /routes", "GET /x",]);
}

#[test]
fn routes_in_the_start_of_a_parent() {
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r##"
package a
import io.vertx.core.Vertx
import io.vertx.ext.web.Router
import io.vertx.kotlin.coroutines.CoroutineVerticle
import org.springframework.beans.factory.annotation.Autowired
import org.springframework.boot.autoconfigure.SpringBootApplication
import org.springframework.stereotype.Component
import javax.annotation.PostConstruct
abstract class Serving : CoroutineVerticle() {
    protected lateinit var router: Router
    override suspend fun start() {
        super.start()
        router = Router.router(vertx)
        router.get("/up").handler { it.response().end("ok") }
        fill(router)
        vertx.createHttpServer().requestHandler(router).listen(8080)
    }
    abstract suspend fun fill(router: Router);
}
@Component
class Boats : Serving() {
    override suspend fun fill(router: Router) { router.post("/boats/find").handler { it.response().end("x") } }
}
@SpringBootApplication
class Application {
    @Autowired
    private lateinit var boats: Boats
    companion object { val vertx by lazy { Vertx.vertx() }
        fun vertx() = vertx }
    @PostConstruct
    fun deploy() { vertx().deployVerticle(boats) }
}
"##,
    )]);
    assert_eq!(api.lines(), ["GET /up", "POST /boats/find",]);
}

#[test]
fn one_file_and_a_folder() {
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r##"
package a
import com.hexagonkt.http.handlers.*
import com.hexagonkt.http.server.*
import com.hexagonkt.http.server.callbacks.UrlCallback
class Pages : HttpController {
    private val base = if (System.getenv("DEV") != null) "file:./static" else "classpath:static"
    private val kites: HttpHandler = path("/kites") { get { ok("x") }
        get("/{id}") { ok("y") } }
    override val handler: HttpHandler = path {
        get(callback = UrlCallback("$base/index.html"))
        get("/main.js", callback = UrlCallback("$base/main.js"))
        get("/files/*", UrlCallback("$base/files"))
        use(kites)
    }
}
fun main() { HttpServer(adapter = JettyServletAdapter(), handler = Pages().handler).start() }
"##,
    )]);
    assert_eq!(
        api.lines(),
        [
            "GET /",
            "GET /files/{path}",
            "GET /kites",
            "GET /kites/{id}",
            "GET /main.js",
        ]
    );
}

#[test]
fn extensions_that_a_class_holds() {
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r##"
package a
import io.ktor.server.application.*
import io.ktor.server.routing.*
import io.ktor.server.response.*
import org.koin.ktor.ext.inject
import org.koin.dsl.module
interface Section { fun Route.register() }
class Kites : Section { override fun Route.register() { get("/kites") { call.respondText("x") } } }
class Boats : Section { override fun Route.register() { route("/boats") { get { call.respondText("x") } } } }
val parts = module { single<Section> { Kites() }
  single { Boats() } }
fun Application.main() {
    val boats by inject<Boats>()
    val kites: Kites by inject()
    routing { route("/api") { with(boats) { register() }
       kites.apply { register() } } }
}
"##,
    )]);
    assert_eq!(api.lines(), ["GET /api/boats", "GET /api/kites"]);
}

#[test]
fn objects_of_koin_in_a_field() {
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r##"
package a
import io.javalin.Javalin
import org.koin.standalone.KoinComponent
import org.koin.standalone.inject
import org.koin.dsl.module.module
// The name is also one of a library.
class Router(val count: Int) { fun register(app: Javalin) { app.get("/x") { it.json("x") } } }
val parts = module {
    single { Router(get()) }
    single<Javalin> { Javalin.create { c -> c.contextPath = "/second" }.also { get<Router>().register(it) } }
}
class Setup : KoinComponent {
    private val router: Router by inject()
    fun setUp(): Javalin {
        val app = Javalin.create { c -> c.contextPath = "/api" }
        router.register(app)
        return app
    }
}
fun main() { Setup().setUp().start() }
"##,
    )]);
    assert_eq!(api.lines(), ["GET /api/x", "GET /second/x",]);
}

#[test]
fn roles_behind_a_handler_without_a_path() {
    let api = java(&[(
        "src/main/java/a/Main.java",
        r##"
package a;
import io.javalin.Javalin;
import static io.javalin.apibuilder.ApiBuilder.*;
import static io.javalin.core.security.SecurityUtil.roles;
public class Main {
    enum R implements io.javalin.core.security.Role { ADMIN }
    public static void main(String[] args) { new Main().go(); }
    void go() {
        Javalin.create().start(7000).routes(() -> path("/a", () -> {
            get(Main::all, roles(R.ADMIN));
            post(ctx -> ctx.result("x"), roles(R.ADMIN));
            
        }));
    }
}
"##,
    )]);
    assert_eq!(api.lines(), ["GET /a", "POST /a",]);
}

#[test]
fn handlers_of_the_library_that_answer() {
    let api = java(&[(
        "src/main/java/a/Main.java",
        r##"
package a;
import io.vertx.core.AbstractVerticle;
import io.vertx.ext.web.Router;
import io.vertx.ext.web.handler.*;
import io.vertx.ext.web.handler.sockjs.SockJSHandler;
import io.vertx.ext.healthchecks.HealthCheckHandler;
public class Main extends AbstractVerticle {
    @Override public void start() {
        Router router = Router.router(vertx);
        router.route().handler(BodyHandler.create());
        SockJSHandler socks = SockJSHandler.create(vertx);
        router.route("/bus/*").handler(socks);
        router.get("/health").handler(HealthCheckHandler.create(vertx));
        router.route("/graphql").handler(GraphQLHandler.create(make()));
        router.route("/x/*").handler(CorsHandler.create("*"));
        router.route("/y").handler(TimeoutHandler.create(5000));
        router.get("/x/a").handler(c -> c.end("x"));
        vertx.createHttpServer().requestHandler(router).listen(8080);
    }
}
"##,
    )]);
    assert_eq!(
        api.lines(),
        [
            "ANY /bus/{wildcard}",
            "ANY /graphql",
            "GET /health",
            "GET /x/a",
        ]
    );
}

#[test]
fn constructors_that_name_another() {
    let api = java(&[(
        "src/main/java/a/Main.java",
        r##"
package a;
import io.javalin.Javalin;
abstract class Part {
    final String at;
    Part() { this("/plain"); }
    Part(String at) { this(at, "v2"); }
    Part(String at, String version) { this.at = "/" + version + at; }
    abstract void add(Javalin app);
}
class Boats extends Part { void add(Javalin app) { app.get(at + "/a", c -> c.result("x")); } }
class Kites extends Part { Kites() { super("/kites"); } void add(Javalin app) { app.get(at + "/b", c -> c.result("x")); } }
public class Main { public static void main(String[] args) {
    Javalin app = Javalin.create();
    new Boats().add(app);
    new Kites().add(app);
    app.start(7000);
} }
"##,
    )]);
    assert_eq!(api.lines(), ["GET /v2/kites/b", "GET /v2/plain/a",]);
}

#[test]
fn constructors_that_name_another_in_kotlin() {
    let api = java(&[(
        "src/main/kotlin/a/Main.kt",
        r##"
package a
import io.javalin.Javalin
abstract class Part(val at: String) {
    constructor(at: String, version: String) : this("/" + version + at)
    abstract fun add(app: Javalin)
}
class Boats : Part { constructor() : super("/plain", "v2")
    override fun add(app: Javalin) { app.get(at + "/a") { it.result("x") } } }
class Kites : Part("/v2/kites") { override fun add(app: Javalin) { app.get(at + "/b") { it.result("x") } } }
fun main() {
    val app = Javalin.create()
    Boats().add(app)
    Kites().add(app)
    app.start(7000)
}
"##,
    )]);
    assert_eq!(api.lines(), ["GET /v2/kites/b", "GET /v2/plain/a",]);
}

/// A framework in use without any route found is said, never left out.
#[test]
fn a_framework_that_gives_nothing() {
    let programs: [&[(&str, &str)]; 6] = [
        &[(
            "src/main/kotlin/a/Main.kt",
            r##"package a
import io.ktor.server.application.*
import io.ktor.server.engine.*
import io.ktor.server.netty.*
fun main() { embeddedServer(Netty, port = 8080, module = Application::mod).start() }
fun Application.mod() { Installer.go(this) }
"##,
        )],
        &[(
            "src/main/java/a/Main.java",
            r##"package a;
import io.javalin.Javalin;
public class Main { public static void main(String[] a) { Javalin app = Javalin.create(); com.other.Lib.install(app); app.start(1); } }
"##,
        )],
        &[(
            "src/main/java/a/Main.java",
            r##"package a;
import io.vertx.core.AbstractVerticle;
import io.vertx.ext.web.Router;
public class Main extends AbstractVerticle { public void start() { Router r = Router.router(vertx); com.other.Lib.install(r); vertx.createHttpServer().requestHandler(r).listen(1); } }
"##,
        )],
        &[(
            "src/main/kotlin/a/Main.kt",
            r##"package a
import org.http4k.core.HttpHandler
import org.http4k.server.*
fun main() { com.other.make().asServer(Undertow(9000)).start() }
"##,
        )],
        &[(
            "src/main/java/a/Main.java",
            r##"package a;
import io.dropwizard.core.Application;
import io.dropwizard.core.setup.Environment;
public class Main extends Application<Conf> { public void run(Conf c, Environment e) { e.jersey().register(new com.other.BoatResource()); } }
"##,
        )],
        &[(
            "src/main/java/a/Main.java",
            r##"package a;
import io.jooby.Jooby;
public class App extends Jooby { { install(new com.other.Mod()); } public static void main(String[] a) { runApp(a, App::new); } }
"##,
        )],
    ];
    for program in programs {
        let api = java(program);
        assert_eq!(
            (api.lines().len(), api.needs().len()),
            (0, 1),
            "{program:?}"
        );
    }
}

#[test]
fn routers_of_an_object_provider() {
    let api = java(&[
        (
            "src/main/java/a/Setup.java",
            r##"package a;
import java.util.*;
import org.springframework.beans.factory.ObjectProvider;
import org.springframework.context.annotation.*;
import org.springframework.web.reactive.function.server.*;
interface Part {
    RouterFunction<ServerResponse> routes();
    String version();
}
class PartsBuilder {
    private final Map<String, List<RouterFunction<ServerResponse>>> byVersion = new HashMap<>();
    PartsBuilder add(Part part) {
        byVersion.computeIfAbsent(part.version(), v -> new LinkedList<>()).add(part.routes());
        return this;
    }
    RouterFunction<ServerResponse> build() {
        var builder = RouterFunctions.route();
        byVersion.forEach((version, routers) -> builder.nest(
            RequestPredicates.path("/parts/" + version),
            () -> routers.stream().reduce(RouterFunction::and).orElse(null)));
        return builder.build();
    }
}
class AllParts implements RouterFunction<ServerResponse> {
    private final RouterFunction<ServerResponse> all;
    AllParts(ObjectProvider<Part> parts) {
        var builder = new PartsBuilder();
        parts.orderedStream().forEach(builder::add);
        all = builder.build();
    }
    public Mono<HandlerFunction<ServerResponse>> route(ServerRequest request) { return all.route(request); }
}
@Configuration
class Setup {
    @Bean AllParts parts(ObjectProvider<Part> parts) { return new AllParts(parts); }
}
"##,
        ),
        (
            "src/main/java/a/Cogs.java",
            r##"package a;
import org.springframework.web.reactive.function.server.*;
@Component
class Cogs implements Part {
    public String version() { return "v1"; }
    public RouterFunction<ServerResponse> routes() {
        return RouterFunctions.route().GET("/cogs", r -> ServerResponse.ok().build()).build();
    }
}
"##,
        ),
        (
            "src/main/java/a/Belts.java",
            r##"package a;
import org.springframework.web.reactive.function.server.*;
@Component
class Belts implements Part {
    public String version() { return "v2"; }
    public RouterFunction<ServerResponse> routes() {
        return RouterFunctions.route().GET("/belts", r -> ServerResponse.ok().build()).build();
    }
}
"##,
        ),
    ]);
    assert_eq!(api.lines(), ["GET /parts/v1/cogs", "GET /parts/v2/belts",]);
}

#[test]
fn routers_kept_under_a_key_that_is_not_known() {
    let api = java(&[
        (
            "src/main/java/a/Setup.java",
            r##"package a;
import java.util.*;
import org.springframework.beans.factory.ObjectProvider;
import org.springframework.context.annotation.*;
import org.springframework.web.reactive.function.server.*;
interface Part {
    RouterFunction<ServerResponse> routes();
    String version();
}
class PartsBuilder {
    private final Map<String, List<RouterFunction<ServerResponse>>> byVersion = new HashMap<>();
    PartsBuilder add(Part part) {
        byVersion.computeIfAbsent(part.version(), v -> new LinkedList<>()).add(part.routes());
        return this;
    }
    RouterFunction<ServerResponse> build() {
        var builder = RouterFunctions.route();
        byVersion.forEach((version, routers) -> builder.nest(
            RequestPredicates.path("/parts/" + version),
            () -> routers.stream().reduce(RouterFunction::and).orElse(null)));
        return builder.build();
    }
}
class AllParts implements RouterFunction<ServerResponse> {
    private final RouterFunction<ServerResponse> all;
    AllParts(List<Part> parts) {
        var builder = new PartsBuilder();
        parts.forEach(builder::add);
        all = builder.build();
    }
    public Mono<HandlerFunction<ServerResponse>> route(ServerRequest request) { return all.route(request); }
}
@Configuration
class Setup {
    @Bean AllParts parts(List<Part> parts) { return new AllParts(parts); }
}
"##,
        ),
        (
            "src/main/java/a/Cogs.java",
            r##"package a;
import org.springframework.web.reactive.function.server.*;
@Component
class Cogs implements Part {
    public String version() { return System.getenv("A"); }
    public RouterFunction<ServerResponse> routes() {
        return RouterFunctions.route().GET("/cogs", r -> ServerResponse.ok().build()).build();
    }
}
"##,
        ),
        (
            "src/main/java/a/Belts.java",
            r##"package a;
import org.springframework.web.reactive.function.server.*;
@Component
class Belts implements Part {
    public String version() { return System.getenv("B"); }
    public RouterFunction<ServerResponse> routes() {
        return RouterFunctions.route().GET("/belts", r -> ServerResponse.ok().build()).build();
    }
}
"##,
        ),
    ]);
    assert_eq!(api.lines(), Vec::<String>::new());
    assert_eq!(api.needs().len(), 2);
}

#[test]
fn a_registry_among_many_methods_of_the_same_name() {
    let api = java(&[
        (
            "src/main/java/a/Setup.java",
            r##"package a;
import java.util.*;
import org.springframework.beans.factory.ObjectProvider;
import org.springframework.context.annotation.*;
import org.springframework.web.reactive.function.server.*;
interface Part {
    RouterFunction<ServerResponse> routes();
    String version();
}
class PartsBuilder {
    private final Map<String, List<RouterFunction<ServerResponse>>> byVersion = new HashMap<>();
    PartsBuilder add(Part part) {
        byVersion.computeIfAbsent(part.version(), v -> new LinkedList<>()).add(part.routes());
        return this;
    }
    RouterFunction<ServerResponse> build() {
        var builder = RouterFunctions.route();
        byVersion.forEach((version, routers) -> builder.nest(
            RequestPredicates.path("/parts/" + version),
            () -> routers.stream().reduce(RouterFunction::and).orElse(null)));
        return builder.build();
    }
}
@Configuration
class Setup {
    @Bean RouterFunction<ServerResponse> parts(ApplicationContext context) {
        var builder = new PartsBuilder();
        context.getBeansOfType(Part.class).values().forEach(builder::add);
        return builder.build();
    }
}
"##,
        ),
        (
            "src/main/java/a/Cogs.java",
            r##"package a;
import org.springframework.web.reactive.function.server.*;
@Component
class Cogs implements Part {
    public String version() { return "v1"; }
    public RouterFunction<ServerResponse> routes() {
        return RouterFunctions.route().GET("/cogs", r -> ServerResponse.ok().build()).build();
    }
}
"##,
        ),
        (
            "src/main/java/a/Belts.java",
            r##"package a;
import org.springframework.web.reactive.function.server.*;
@Component
class Belts implements Part {
    public String version() { return "v2"; }
    public RouterFunction<ServerResponse> routes() {
        return RouterFunctions.route().GET("/belts", r -> ServerResponse.ok().build()).build();
    }
}
"##,
        ),
        (
            "src/main/java/a/Shelves.java",
            r##"package a;
import java.util.*;
class Shelf0 {
    private final List<String> all = new ArrayList<>();
    Shelf0 add(String one) { all.add(one); return this; }
    String build() { return String.join(",", all); }
}
class Shelf1 {
    private final List<String> all = new ArrayList<>();
    Shelf1 add(String one) { all.add(one); return this; }
    String build() { return String.join(",", all); }
}
class Shelf2 {
    private final List<String> all = new ArrayList<>();
    Shelf2 add(String one) { all.add(one); return this; }
    String build() { return String.join(",", all); }
}
class Shelf3 {
    private final List<String> all = new ArrayList<>();
    Shelf3 add(String one) { all.add(one); return this; }
    String build() { return String.join(",", all); }
}
class Shelf4 {
    private final List<String> all = new ArrayList<>();
    Shelf4 add(String one) { all.add(one); return this; }
    String build() { return String.join(",", all); }
}
class Shelf5 {
    private final List<String> all = new ArrayList<>();
    Shelf5 add(String one) { all.add(one); return this; }
    String build() { return String.join(",", all); }
}
"##,
        ),
    ]);
    assert_eq!(api.lines(), ["GET /parts/v1/cogs", "GET /parts/v2/belts",]);
}

#[test]
fn files_served_for_a_pattern() {
    let api = java(&[(
        "src/main/java/a/Files.java",
        r##"package a;
import org.springframework.context.annotation.*;
import org.springframework.web.servlet.config.annotation.*;
@Configuration
class Files implements WebMvcConfigurer {
    @Override public void addResourceHandlers(ResourceHandlerRegistry registry) {
        registry.addResourceHandler("/css/**", "/favicon.ico", "/pages*", "/themes/{theme}/{*file}").addResourceLocations("classpath:/public/");
    }
}
"##,
    )]);
    assert_eq!(
        api.lines(),
        [
            "GET /css/{path}",
            "GET /favicon.ico",
            "GET /pages{path}",
            "GET /themes/{theme}/{file}",
        ]
    );
}

/// The path before a group is not known: its routes are looked at by a person.
#[test]
fn a_group_below_a_path_that_is_not_known() {
    let programs: [&[(&str, &str)]; 5] = [
        &[(
            "src/main/java/a/Main.java",
            r##"package a;
import io.vertx.ext.web.*;
import io.vertx.core.*;
class A extends AbstractVerticle { public void start() { Router r = Router.router(vertx); Router s = Router.router(vertx); s.get("/a").handler(c -> c.end()); r.route(System.getenv("P")).subRouter(s); vertx.createHttpServer().requestHandler(r).listen(1); } }
"##,
        )],
        &[(
            "src/main/java/a/Main.java",
            r##"package a;
import io.jooby.*;
class B extends Jooby {{ get("/a", c -> ""); }}
class A extends Jooby {{ mount(System.getenv("P"), new B()); }}
"##,
        )],
        &[(
            "src/main/kotlin/a/Main.kt",
            r##"package a
import org.http4k.core.*
import org.http4k.routing.*
import org.http4k.server.*
fun main() { val app = routes(System.getenv("P") bind routes("/a" bind Method.GET to { Response(Status.OK) })); app.asServer(SunHttp(1)).start() }
"##,
        )],
        &[(
            "src/main/kotlin/a/Main.kt",
            r##"package a
import io.ktor.server.application.*
import io.ktor.server.routing.*
import io.ktor.server.response.*
fun Application.module() { routing { route(System.getenv("P")) { get("/a") { call.respondText("x") } } } }
"##,
        )],
        &[(
            "src/main/java/a/Main.java",
            r##"package a;
import io.javalin.Javalin;
import static io.javalin.apibuilder.ApiBuilder.*;
class A { public static void main(String[] x) { Javalin.create(c -> c.router.apiBuilder(() -> path(System.getenv("P"), () -> get("/a", q -> q.result(""))))).start(); } }
"##,
        )],
    ];
    for program in programs {
        let api = java(program);
        assert_eq!(api.lines(), Vec::<String>::new(), "{program:?}");
        assert!(!api.needs().is_empty(), "{program:?}");
    }
}

/// The path before a whole application is part of the server's address.
#[test]
fn an_application_below_a_path_that_is_not_known() {
    let programs: [&[(&str, &str)]; 6] = [
        &[
            (
                "src/main/java/a/Main.java",
                r##"package a;
import org.springframework.web.bind.annotation.*;
@RestController class A { @GetMapping("/a") String a() { return ""; } }
"##,
            ),
            (
                "src/main/resources/application.properties",
                r##"server.servlet.context-path=${BASE}
"##,
            ),
        ],
        &[(
            "src/main/java/a/Main.java",
            r##"package a;
import jakarta.ws.rs.*;
import jakarta.ws.rs.core.*;
@ApplicationPath(Lib.PATH) class App extends Application {}
@Path("/a") class A { @GET public String a() { return ""; } }
"##,
        )],
        &[(
            "src/main/java/a/Main.java",
            r##"package a;
import jakarta.ws.rs.*;
import io.dropwizard.core.*;
import io.dropwizard.core.setup.*;
@Path("/a") class A { @GET public String a() { return ""; } }
class App extends Application<Conf> { public void run(Conf c, Environment e) { e.jersey().setUrlPattern(System.getenv("P")); e.jersey().register(new A()); } }
"##,
        )],
        &[
            (
                "src/main/java/a/Main.java",
                r##"package a;
import io.micronaut.http.annotation.*;
@Controller("/b") class A { @Get("/a") String a() { return ""; } }
"##,
            ),
            (
                "src/main/resources/application.yml",
                r##"micronaut:
  server:
    context-path: ${BASE}
"##,
            ),
        ],
        &[(
            "src/main/kotlin/a/Main.kt",
            r##"package a
import com.hexagontk.http.server.*
import com.hexagontk.http.handlers.*
fun main() { val s = HttpServer(NettyServerAdapter(), HttpServerSettings(contextPath = System.getenv("P"))) { get("/a") { ok("x") } }; s.start() }
"##,
        )],
        &[
            (
                "src/main/java/a/Main.java",
                r##"package a;
import jakarta.ws.rs.*;
import io.quarkus.runtime.*;
@Path("/a") class A { @GET public String a() { return ""; } }
"##,
            ),
            (
                "src/main/resources/application.properties",
                r##"quarkus.http.root-path=${BASE}
"##,
            ),
            (
                "pom.xml",
                r##"<project><dependencies><dependency><groupId>io.quarkus</groupId><artifactId>quarkus-rest</artifactId></dependency></dependencies></project>"##,
            ),
        ],
    ];
    for program in programs {
        let api = java(program);
        assert_eq!(
            (api.lines().len(), api.needs().len()),
            (1, 1),
            "{program:?}"
        );
        assert!(!api.lines()[0].contains('$'), "{program:?}");
    }
}
