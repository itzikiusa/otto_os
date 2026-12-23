//! Small programs, each with one habit that was once read wrongly. The lines
//! below them say everything that must be found.

use crate::langs::oo::testing::*;

/// The path before all routes, error pages, helpers that extend the context and own methods.
#[test]
fn javalin_contexts_errors_and_extensions() {
    let api = java(&[(
        "src/main/kotlin/a/App.kt",
        r#"package a

import io.javalin.Javalin
import io.javalin.http.Context
import io.javalin.http.NotFoundResponse

data class Tent(val id: Int, val poles: List<String>)

fun Context.tentId() = pathParam("tentId").toInt()

fun main() {
    val app = Javalin.create { it.router.contextPath = "/camp"; it.staticFiles.add("/public") }
    app.get("/tents/{tentId}") { ctx ->
        val id = ctx.tentId()
        if (id == 0) throw NotFoundResponse()
        ctx.json(Tent(id, listOf()))
    }
    app.get("/old") { it.redirect("/camp/new") }
    app.post("/tents/{tentId}/photo") { ctx ->
        val photo = ctx.uploadedFiles().firstOrNull { it.filename() != "" }
        val named = ctx.uploadedFile("front")
        ctx.status(if (named == null) 400 else 201)
    }
    app.start(7000)
}
"#,
    )]);
    assert_eq!(api.told(), ["GET /camp/old () > 302 text/plain string", "GET /camp/tents/{tentId} (path tentId integer!) > 200 application/json Tent, 404 text/plain string, 404 application/json object", "POST /camp/tents/{tentId}/photo () < multipart/form-data object > 201, 400"]);
}

/// Routes given as lambdas, matchers of paths and bodies as trees.
#[test]
fn helidon_services_and_matchers() {
    let api = java(&[(
        "src/main/java/a/Main.java",
        r#"package a;

import io.helidon.http.Method;
import io.helidon.http.PathMatchers;
import io.helidon.http.Status;
import io.helidon.webserver.WebServer;
import io.helidon.webserver.http.HttpRouting;

public class Main {
  public static void main(String[] args) {
    WebServer.builder().routing(Main::routes).build().start();
  }
  static void routes(HttpRouting.Builder routing) {
    routing
        .register("/kilns", rules -> rules.get("/{no}", (req, res) -> res.send(req.path().pathParameters().get("no"))))
        .route(Method.DELETE, PathMatchers.create("/kilns/{no}"), (req, res) -> res.status(Status.NO_CONTENT_204).send());
  }
}
"#,
    )]);
    assert_eq!(
        api.told(),
        [
            "DELETE /kilns/{no} () > 204",
            "GET /kilns/{no} (path no string!) > 200 text/plain string"
        ]
    );
}

/// A sub-router keeps its mount, and a JSON body is known by the fields that are read.
#[test]
fn vertx_sub_routers_and_trees() {
    let api = java(&[(
        "src/main/java/a/Main.java",
        r#"package a;

import io.vertx.core.AbstractVerticle;
import io.vertx.core.json.JsonArray;
import io.vertx.core.json.JsonObject;
import io.vertx.ext.web.Router;
import io.vertx.ext.web.handler.BodyHandler;

public class Main extends AbstractVerticle {
  public void start() {
    Router api = Router.router(vertx);
    api.get("/").handler(ctx -> ctx.json(new JsonArray().add(new JsonObject().put("id", 1))));
    api.post("/").handler(ctx -> {
      JsonObject body = ctx.body().asJsonObject();
      String name = body.getString("name");
      int size = body.getInteger("size");
      ctx.response().setStatusCode(201).end(new JsonObject().put("name", name).encode());
    });
    Router root = Router.router(vertx);
    root.route().handler(BodyHandler.create());
    root.route("/buoys/*").subRouter(api);
    vertx.createHttpServer().requestHandler(root).listen(8080);
  }
}
"#,
    )]);
    assert_eq!(
        api.told(),
        [
            "GET /buoys/ () > 200 application/json array",
            "POST /buoys/ () < application/json object! > 201 application/json object"
        ]
    );
}

/// Resource.builder and what sub-resources take from the path before them.
#[test]
fn resources_built_in_code() {
    let api = java(&[(
        "src/main/java/a/App.java",
        r#"package a;

import jakarta.ws.rs.*;
import org.glassfish.jersey.server.ResourceConfig;
import org.glassfish.jersey.server.model.Resource;

@ApplicationPath("/v1")
public class App extends ResourceConfig {
  public App() {
    register(Mills.class);
    Resource.Builder stones = Resource.builder("stones");
    stones.addMethod("GET").produces("text/plain").handledBy(ctx -> "stone");
    registerResources(stones.build());
  }
}
@Path("mills")
class Mills {
  @Path("{mill}/wheels")
  public Wheels wheels(@PathParam("mill") int mill) { return new Wheels(mill); }
}
class Wheels {
  private final int mill;
  Wheels(int mill) { this.mill = mill; }
  @GET @Path("{no}") @Produces("application/json")
  public long one(@PathParam("no") long no) { return no; }
}
"#,
    )]);
    assert_eq!(api.told(), ["GET /v1/mills/{mill}/wheels/{no} (path mill integer!, path no integer!) > 200 application/json integer", "GET /v1/stones () > 200 text/plain string"]);
}

/// Routes of a builder, and a login that the settings ask for.
#[test]
fn micronaut_routes_in_code() {
    let api = java(&[
        (
            "src/main/java/a/Routes.java",
            r#"package a;

import io.micronaut.context.ExecutionHandleLocator;
import io.micronaut.http.HttpResponse;
import io.micronaut.http.annotation.*;
import io.micronaut.web.router.DefaultRouteBuilder;
import jakarta.inject.Inject;
import jakarta.inject.Singleton;

@Singleton
public class Routes extends DefaultRouteBuilder {
  public Routes(ExecutionHandleLocator locator, UriNamingStrategy naming) { super(locator, naming); }

  @Inject
  void gates(Gates gates) { DELETE("/gates/{no}", gates, "close", int.class); }
}
@Singleton
class Gates {
  public HttpResponse<Void> close(int no) { return HttpResponse.noContent(); }
}
"#,
        ),
        (
            "src/main/resources/application.yml",
            r#"micronaut:
  server:
    context-path: /farm
"#,
        ),
    ]);
    assert_eq!(api.told(), ["DELETE /gates/{no} (path no integer!) > 204"]);
}

/// Several paths, versions and errors that one controller handles itself.
#[test]
fn spring_routes_of_several_values() {
    let api = java(&[(
        "src/main/java/a/Wells.java",
        r#"package a;

import java.util.List;
import org.springframework.http.*;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.multipart.MultipartFile;

@RestController
@RequestMapping({"/wells", "/springs"})
public class Wells {
  record Trouble(String text) {}

  @GetMapping("/{no}")
  public int depth(@PathVariable int no) {
    if (no == 0) throw new IllegalStateException();
    return no;
  }
  @PostMapping(path = "/{no}/chart", consumes = MediaType.MULTIPART_FORM_DATA_VALUE)
  @ResponseStatus(HttpStatus.NO_CONTENT)
  public void chart(@PathVariable int no, @RequestPart MultipartFile chart) {}

  @ExceptionHandler
  @ResponseStatus(HttpStatus.CONFLICT)
  public Trouble trouble(IllegalStateException e) { return new Trouble("x"); }
}
"#,
    )]);
    assert_eq!(api.told(), ["GET /springs/{no} (path no integer!) > 200 application/json integer, 409 application/json Trouble", "GET /wells/{no} (path no integer!) > 200 application/json integer, 409 application/json Trouble", "POST /springs/{no}/chart (path no integer!) < multipart/form-data object! > 204, 409 application/json Trouble", "POST /wells/{no}/chart (path no integer!) < multipart/form-data object! > 204, 409 application/json Trouble"]);
}

/// Predicates joined by `or` give a route each.
#[test]
fn router_functions_with_choices() {
    let api = java(&[(
        "src/main/java/a/Router.java",
        r#"package a;

import static org.springframework.web.reactive.function.server.RequestPredicates.*;
import static org.springframework.web.reactive.function.server.RouterFunctions.route;

import org.springframework.context.annotation.*;
import org.springframework.web.reactive.function.server.*;

@Configuration
public class Router {
  @Bean
  RouterFunction<ServerResponse> bells() {
    return route(GET("/bells/{no}").or(GET("/chimes/{no}")), r -> ServerResponse.ok().bodyValue(r.pathVariable("no")));
  }
}
"#,
    )]);
    assert_eq!(
        api.told(),
        [
            "GET /bells/{no} (path no string!) > 200 text/plain string",
            "GET /chimes/{no} (path no string!) > 200 text/plain string"
        ]
    );
}

/// A created text is a body, not an address, and uploads are asked for by name.
#[test]
fn play_answers_with_text() {
    let api = java(&[
        (
            "conf/routes",
            r#"POST  /files/:id   controllers.Files.save(request: Request, id: Long)
GET   /me         controllers.Files.me(request: Request)
"#,
        ),
        (
            "app/controllers/Files.java",
            r#"package controllers;

import play.mvc.*;

public class Files extends Controller {
  public Result save(Http.Request request, Long id) {
    Http.MultipartFormData<Object> form = request.body().asMultipartFormData();
    Http.MultipartFormData.FilePart<Object> file = form.getFile("deed");
    return file == null ? badRequest("missing") : created(file.getFilename());
  }
  @Security.Authenticated
  public Result me(Http.Request request) { return ok("me"); }
}
"#,
        ),
    ]);
    assert_eq!(api.told(), ["GET /me () > 200 text/plain string, 401 ? [unknown]", "POST /files/{id} (path id integer!) < multipart/form-data object! > 201 text/plain string, 400 text/plain string, 400 text/html string"]);
}

/// Logins hold for the routes inside them, and a path of the route wins over a name of the query.
#[test]
fn ktor_nested_logins_and_helpers() {
    let api = java(&[(
        "src/main/kotlin/a/App.kt",
        r#"package a

import io.ktor.http.*
import io.ktor.server.application.*
import io.ktor.server.auth.*
import io.ktor.server.request.*
import io.ktor.server.response.*
import io.ktor.server.routing.*

data class Note(val id: Int, val text: String?)

fun Application.module() {
    install(Authentication) { bearer("staff") { authenticate { null } } }
    routing {
        route("/notes") {
            get("/{id}") {
                val id = call.parameters["id"]?.toIntOrNull() ?: return@get call.respond(HttpStatusCode.BadRequest)
                val full = call.request.queryParameters["full"]
                call.respond(Note(id, full))
            }
            authenticate("staff") {
                delete("/{id}") { call.respond(HttpStatusCode.NoContent) }
            }
        }
    }
}
"#,
    )]);
    assert_eq!(api.told(), ["DELETE /notes/{id} () > 204 [bearer]", "GET /notes/{id} (path id integer!, query full string) > 200 application/json Note, 400"]);
}

/// A filter before one handler guards that one only.
#[test]
fn http4k_filters_and_pairs() {
    let api = java(&[(
        "src/main/kotlin/a/App.kt",
        r#"package a

import org.http4k.core.*
import org.http4k.core.Method.*
import org.http4k.core.Status.Companion.NO_CONTENT
import org.http4k.core.Status.Companion.OK
import org.http4k.core.Status.Companion.UNAUTHORIZED
import org.http4k.routing.*
import org.http4k.server.*

val guard = Filter { next -> { r -> if (r.header("Authorization") != "Bearer k") Response(UNAUTHORIZED) else next(r) } }

val app = routes(
    "/vats/{no}" bind GET to { r -> Response(OK).body(r.path("no")!!) },
    "/vats" bind routes(
        DELETE to guard.then { _ -> Response(NO_CONTENT) },
    ),
)

fun main() { app.asServer(SunHttp(9000)).start() }
"#,
    )]);
    assert_eq!(
        api.told(),
        [
            "DELETE /vats () > 204, 401 [bearer]",
            "GET /vats/{no} (path no string!) > 200 text/plain string"
        ]
    );
}

/// Redirects of the framework, stopped requests and a body read as a class.
#[test]
fn spark_redirects_and_forms() {
    let api = java(&[(
        "src/main/kotlin/a/App.kt",
        r#"package a

import com.google.gson.Gson
import spark.Spark.*

data class Jar(val id: Int)

fun main() {
    val gson = Gson()
    redirect.get("/jam", "/jars")
    before("/jars/*") { req, _ -> if (req.headers("Authorization") != "Basic x") halt(401) }
    get("/jars/:id") { req, res ->
        res.type("application/json")
        gson.toJson(Jar(req.params(":id").toInt()))
    }
    post("/jars") { req, res ->
        val jar = gson.fromJson(req.body(), Jar::class.java)
        res.status(204)
        ""
    }
}
"#,
    )]);
    assert_eq!(
        api.told(),
        [
            "GET /jam () > 302",
            "GET /jars/{id} (path id integer!) > 200 application/json Jar, 401 [basic]",
            "POST /jars () < application/json Jar! > 204"
        ]
    );
}

/// Handlers made outside of the block, and a body read with a type.
#[test]
fn hexagon_handlers_on_their_own() {
    let api = java(&[(
        "src/main/kotlin/a/App.kt",
        r#"package a

import com.fasterxml.jackson.module.kotlin.jacksonObjectMapper
import com.fasterxml.jackson.module.kotlin.readValue
import com.hexagontk.http.model.*
import com.hexagontk.http.server.*
import com.hexagontk.http.handlers.*

data class Rope(val metres: Int)

private val mapper = jacksonObjectMapper()

val server = HttpServer(JettyServletAdapter(), path("/ropes") {
    get("/{no}") { ok(pathParameters["no"] ?: "") }
    post {
        val rope = mapper.readValue<Rope>(request.bodyString())
        created("x")
    }
})
fun main() { server.start() }
"#,
    )]);
    assert_eq!(
        api.told(),
        [
            "GET /ropes/{no} (path no string!) > 200 text/plain string",
            "POST /ropes () < application/json Rope! > 201 text/plain string"
        ]
    );
}

/// The root path of the settings holds for resources, bundles serve files beside it.
#[test]
fn dropwizard_assets_and_root() {
    let api = java(&[
        (
            "src/main/java/a/App.java",
            r#"package a;

import io.dropwizard.core.*;
import io.dropwizard.core.setup.*;
import io.dropwizard.assets.AssetsBundle;
import jakarta.ws.rs.*;

public class App extends Application<Configuration> {
  public void initialize(Bootstrap<Configuration> b) { b.addBundle(new AssetsBundle("/web", "/ui")); }
  public void run(Configuration c, Environment env) { env.jersey().register(new Oars()); }
}
@Path("/oars")
class Oars {
  @GET public String all() { return "x"; }
}
"#,
        ),
        (
            "config.yml",
            r#"server:
  rootPath: /api/*
"#,
        ),
    ]);
    assert_eq!(
        api.told(),
        [
            "GET /api/oars () > 200 text/plain string",
            "GET /ui/{path} (path path string!) > 200 */* string"
        ]
    );
}

/// A method that throws one of the library's errors answers with its status.
#[test]
fn quarkus_text_with_an_error() {
    let api = java(&[
        (
            "pom.xml",
            r#"<project><dependencies><dependency><groupId>io.quarkus</groupId><artifactId>quarkus-rest</artifactId></dependency></dependencies></project>"#,
        ),
        (
            "src/main/java/a/Nets.java",
            r#"package a;

import jakarta.ws.rs.*;
import org.jboss.resteasy.reactive.*;

@Path("/nets")
public class Nets {
  @GET @Path("/{no}")
  public String one(@RestPath int no, @RestQuery @DefaultValue("5") int mesh, @RestCookie String port) {
    if (no == 0) throw new NotFoundException();
    return "x";
  }
}
"#,
        ),
    ]);
    assert_eq!(api.told(), ["GET /nets/{no} (cookie port string, path no integer!, query mesh integer) > 200 text/plain string, 404 ?"]);
}

/// Files, forms and an own status.
#[test]
fn jooby_routes_and_uploads() {
    let api = java(&[(
        "src/main/java/a/App.java",
        r#"package a;

import io.jooby.*;

public class App extends Jooby {
  {
    path("/casks", () -> {
      get("/{no}", ctx -> ctx.path("no").intValue());
      post("/{no}/label", ctx -> {
        FileUpload label = ctx.file("label");
        ctx.setResponseCode(StatusCode.CREATED);
        return label.getFileName();
      });
      delete("/{no}", ctx -> ctx.send(StatusCode.NO_CONTENT));
    });
  }
  public static void main(String[] args) { runApp(args, App::new); }
}
"#,
    )]);
    assert_eq!(
        api.told(),
        [
            "DELETE /casks/{no} () > 204",
            "GET /casks/{no} (path no integer!) > 200 application/json integer",
            "POST /casks/{no}/label () < multipart/form-data object > 201 text/plain string"
        ]
    );
}

/// Every version is told, a condition with several values counts in full.
#[test]
fn spring_versions_and_conditions() {
    let api = java(&[
        (
            "src/main/java/a/Web.java",
            r#"package a;

import org.springframework.context.annotation.Configuration;
import org.springframework.web.servlet.config.annotation.*;

@Configuration
public class Web implements WebMvcConfigurer {
  @Override
  public void configureApiVersioning(ApiVersionConfigurer c) { c.useRequestHeader("X-Edition"); }
}
"#,
        ),
        (
            "src/main/java/a/Kites.java",
            r#"package a;

import java.util.List;
import org.springframework.http.*;
import org.springframework.web.bind.annotation.*;

@RestController
@RequestMapping("/kites")
public class Kites {
  record Kite(int no) {}

  @GetMapping(path = "/{no}", version = "1")
  public Kite old(@PathVariable int no) { return new Kite(no); }
  @GetMapping(path = "/{no}", version = "2")
  public Kite now(@PathVariable int no) { return new Kite(no); }
  @PutMapping(path = "/{no}", headers = {"X-Wind=strong", "X-Field"}, params = {"mode=fly", "!dry"})
  public ResponseEntity<Void> fly(@PathVariable int no) { return ResponseEntity.accepted().build(); }
  @RequestMapping(path = {"/flown", "/lost"}, method = {RequestMethod.GET, RequestMethod.DELETE}, produces = {"text/csv", "text/plain"})
  public String lists() { return "x"; }
}
"#,
        ),
    ]);
    assert_eq!(api.told(), ["DELETE /kites/flown () > 200 text/csv string", "DELETE /kites/lost () > 200 text/csv string", "GET /kites/flown () > 200 text/csv string", "GET /kites/lost () > 200 text/csv string", "GET /kites/{no} (header X-Edition string!, path no integer!) > 200 application/json Kite", "GET /kites/{no} (header X-Edition string!, path no integer!) > 200 application/json Kite", "PUT /kites/{no} (header X-Field string!, header X-Wind string!, path no integer!, query mode string!) > 202"]);
}

/// A default version makes the parameter optional.
#[test]
fn spring_version_from_the_settings() {
    let api = java(&[
        (
            "src/main/resources/application.yml",
            r#"spring:
  mvc:
    apiversion:
      default: 1.0
      use:
        query-parameter: edition
"#,
        ),
        (
            "src/main/java/a/Kites.java",
            r#"package a;

import org.springframework.web.bind.annotation.*;

@RestController
public class Kites {
  @GetMapping(path = "/kites", version = "1.0")
  public int count() { return 1; }
}
"#,
        ),
    ]);
    assert_eq!(
        api.told(),
        ["GET /kites (query edition string) > 200 application/json integer"]
    );
}

/// Filters answer before the method, paths and logins stand in the settings.
#[test]
fn quarkus_early_answers_and_settings() {
    let api = java(&[
        (
            "pom.xml",
            r#"<project><dependencies><dependency><groupId>io.quarkus</groupId><artifactId>quarkus-rest-jackson</artifactId></dependency></dependencies></project>"#,
        ),
        (
            "src/main/resources/application.properties",
            r#"quarkus.http.root-path=/yard
quarkus.rest.path=/v2
quarkus.http.auth.basic=true
quarkus.http.auth.permission.staff.paths=/yard/v2/cranes/*
quarkus.http.auth.permission.staff.methods=DELETE
quarkus.http.auth.permission.staff.policy=authenticated
"#,
        ),
        (
            "src/main/java/a/Cranes.java",
            r#"package a;

import jakarta.ws.rs.*;
import jakarta.ws.rs.container.*;
import jakarta.ws.rs.core.*;
import org.jboss.resteasy.reactive.*;
import org.jboss.resteasy.reactive.server.ServerRequestFilter;

@Path("/cranes")
public class Cranes {
  public record Crane(int no, String place) {}

  @GET @Path("/{no}")
  public RestResponse<Crane> one(@RestPath int no) {
    if (no < 1) return RestResponse.notFound();
    return RestResponse.ok(new Crane(no, "x"));
  }
  @POST @ResponseStatus(201)
  public Crane add(Crane crane) { return crane; }
  @DELETE @Path("/{no}")
  public void drop(@RestPath int no) {}
}
class Gate {
  @ServerRequestFilter
  public Response closed(ContainerRequestContext ctx) {
    if (ctx.getHeaderString("X-Closed") != null) return Response.status(503).build();
    return null;
  }
}
"#,
        ),
    ]);
    assert_eq!(api.told(), ["DELETE /yard/v2/cranes/{no} (header X-Closed string, path no integer!) > 204, 503 [basic]", "GET /yard/v2/cranes/{no} (header X-Closed string, path no integer!) > 200 application/json Crane, 404, 503", "POST /yard/v2/cranes (header X-Closed string) < application/json Crane! > 201 application/json Crane, 400, 503"]);
}

/// What stands before the routes of a block holds for that block only.
#[test]
fn jooby_blocks_keep_their_filters() {
    let api = java(&[(
        "src/main/kotlin/a/App.kt",
        r#"package a

import io.jooby.*
import io.jooby.kt.*

fun main(args: Array<String>) {
    runApp(args) {
        get("/tide") { "high" }
        routes {
            before {
                if (ctx.header("X-Crew").isMissing()) throw StatusCodeException(StatusCode.FORBIDDEN)
            }
            get("/crew/{no}") { ctx.path("no").intValue() }
        }
        get("/moon") { "full" }
    }
}
"#,
    )]);
    assert_eq!(api.told(), ["GET /crew/{no} (header X-Crew string, path no integer!) > 200 application/json integer, 403 ? [unknown]", "GET /moon () > 200 text/plain string", "GET /tide () > 200 text/plain string"]);
}

/// Routes chosen by header, parameter, host or method keep their path.
#[test]
fn ktor_selectors() {
    let api = java(&[(
        "src/main/kotlin/a/App.kt",
        r#"package a

import io.ktor.http.*
import io.ktor.server.application.*
import io.ktor.server.response.*
import io.ktor.server.routing.*

fun Application.module() {
    routing {
        route("/sails") {
            header("X-Rig", "sloop") {
                get { call.respondText("sloop") }
            }
            param("size") {
                get("/sized") { call.respondText(call.parameters["size"]!!) }
            }
            optionalParam("hue") {
                get("/dyed") { call.respondText("x") }
            }
            accept(ContentType.Text.CSV) {
                get("/table") { call.respondText("a;b", ContentType.Text.CSV) }
            }
            method(HttpMethod.Patch) {
                handle { call.respond(HttpStatusCode.Accepted) }
            }
        }
        host("dock.example") {
            get("/berths") { call.respondText("x") }
        }
        route("/flags", HttpMethod.Put) {
            handle { call.respond(HttpStatusCode.NoContent) }
        }
    }
}
"#,
    )]);
    assert_eq!(
        api.told(),
        [
            "GET /berths () > 200 text/plain string",
            "GET /sails (header X-Rig string!) > 200 text/plain string",
            "GET /sails/dyed (query hue string) > 200 text/plain string",
            "GET /sails/sized (query size string!) > 200 text/plain string",
            "GET /sails/table () > 200 text/csv string",
            "PATCH /sails () > 202",
            "PUT /flags () > 204"
        ]
    );
}

/// A login of the contract holds for its routes, one route may lift it.
#[test]
fn http4k_contract_filters() {
    let api = java(&[(
        "src/main/kotlin/a/App.kt",
        r#"package a

import org.http4k.contract.*
import org.http4k.contract.openapi.OpenApi3
import org.http4k.contract.security.*
import org.http4k.core.*
import org.http4k.core.Method.*
import org.http4k.core.Status.Companion.OK
import org.http4k.core.Status.Companion.ACCEPTED
import org.http4k.filter.ServerFilters
import org.http4k.lens.*
import org.http4k.routing.*
import org.http4k.server.*

val no = Path.int().of("no")
val depth = Query.int().optional("depth")
val key = Header.required("X-Dock")

val contract = contract {
    renderer = OpenApi3(ApiInfo("Docks", "1"))
    descriptionPath = "/docks.json"
    security = ApiKeySecurity(Query.required("key"), { true })
    routes += "/docks" / no meta {
        summary = "One dock"
        queries += depth
        headers += key
        returning(OK)
    } bindContract GET to { n -> { _: Request -> Response(OK).body("dock " + n) } }
    routes += "/open" meta {
        security = NoSecurity
        returning(ACCEPTED)
    } bindContract POST to { _: Request -> Response(ACCEPTED) }
}

val app = routes(
    "/v1" bind contract,
    "/back" bind ServerFilters.BasicAuth("back", "u", "p").then(routes("/log" bind GET to { _: Request -> Response(OK).body("x") })),
)

fun main() { app.asServer(SunHttp(9000)).start() }
"#,
    )]);
    assert_eq!(api.told(), ["GET /back/log () > 200 text/plain string [basic]", "GET /v1/docks.json () > 200 application/json object", "GET /v1/docks/{no} (header X-Dock string!, path no integer!, query depth integer) > 200 text/plain string [query key]", "POST /v1/open () > 202"]);
}

/// Rules of the settings come before the login that holds everywhere.
#[test]
fn micronaut_login_from_the_settings() {
    let api = java(&[
        (
            "build.gradle",
            r#"dependencies { implementation("io.micronaut.security:micronaut-security-jwt") }
"#,
        ),
        (
            "src/main/resources/application.yml",
            r#"micronaut:
  server:
    context-path: /mill
  security:
    authentication: bearer
    intercept-url-map:
      - pattern: /flour/**
        http-method: GET
        access:
          - isAnonymous()
      - pattern: /flour/**
        access:
          - isAuthenticated()
"#,
        ),
        (
            "src/main/java/a/Flour.java",
            r#"package a;

import io.micronaut.http.annotation.*;
import io.micronaut.http.*;

@Controller("/flour")
public class Flour {
  @Get(uri = "/{no}", produces = MediaType.TEXT_PLAIN) public String one(int no) { return "x"; }
  @Delete("/{no}") @Status(HttpStatus.NO_CONTENT) public void drop(int no) {}
}
@Controller("/husks")
class Husks {
  @Get public int count() { return 1; }
}
"#,
        ),
    ]);
    assert_eq!(
        api.told(),
        [
            "DELETE /mill/flour/{no} (path no integer!) > 204 [bearer]",
            "GET /mill/flour/{no} (path no integer!) > 200 text/plain string",
            "GET /mill/husks () > 200 application/json integer [bearer]"
        ]
    );
}

/// A list in the body has the type its elements are read with.
#[test]
fn vertx_arrays_in_the_body() {
    let api = java(&[(
        "src/main/java/a/Main.java",
        r#"package a;

import io.vertx.core.*;
import io.vertx.core.json.*;
import io.vertx.ext.web.*;
import io.vertx.ext.web.handler.BodyHandler;

public class Main extends AbstractVerticle {
  public void start() {
    Router router = Router.router(vertx);
    router.route().handler(BodyHandler.create());
    router.post("/hives").handler(ctx -> {
      JsonObject in = ctx.body().asJsonObject();
      String name = in.getString("name");
      JsonArray frames = in.getJsonArray("frames");
      JsonObject keeper = in.getJsonObject("keeper");
      int age = keeper.getInteger("age", 0);
      ctx.response().setStatusCode(201).putHeader("content-type", "application/json")
        .end(new JsonObject().put("name", name).put("frames", frames.size()).encode());
    });
    router.put("/hives").handler(ctx -> {
      JsonArray all = ctx.body().asJsonArray();
      ctx.response().setStatusCode(204).end();
    });
    vertx.createHttpServer().requestHandler(router).listen(8080);
  }
}
"#,
    )]);
    assert_eq!(
        api.told(),
        [
            "POST /hives () < application/json object! > 201 application/json object",
            "PUT /hives () < application/json array! > 204"
        ]
    );
}

/// An upload may be absent, files are served where the settings say.
#[test]
fn spring_uploads_and_static_files() {
    let api = java(&[
        (
            "src/main/resources/application.properties",
            r#"spring.mvc.static-path-pattern=/files/**
"#,
        ),
        ("src/main/resources/static/logo.svg", r#"<svg/>"#),
        (
            "src/main/java/a/Wax.java",
            r#"package a;

import org.springframework.web.bind.annotation.*;
import org.springframework.web.multipart.MultipartFile;

@RestController
public class Wax {
  @PostMapping("/wax")
  public String add(@RequestParam("sheet") MultipartFile sheet, @RequestParam(value = "side", required = false) MultipartFile side, @RequestParam String tint) {
    return tint;
  }
}
"#,
        ),
    ]);
    assert_eq!(
        api.told(),
        [
            "GET /files/{path} (path path string!) > 200 */* string",
            "POST /wax (query tint string!) < multipart/form-data object! > 200 text/plain string"
        ]
    );
}
