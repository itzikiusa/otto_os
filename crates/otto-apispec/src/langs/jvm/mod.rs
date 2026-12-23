//! Java and Kotlin.
//!
//! Both are read into one program, since an application may use either for its
//! controllers and the types they answer with.

#[cfg(test)]
mod cases;
mod contract;
mod docs;
mod generic;
mod helidon;
mod hexagon;
mod http4k;
mod javalin;
mod jaxrs;
mod jooby;
mod koin;
mod ktor;
mod micronaut;
mod mvc;
mod play;
mod quarkus;
mod security;
mod servlet;
#[cfg(test)]
mod shapes;
mod sird;
mod spark;
mod spring;
mod spring_fn;
mod vertx;

use std::rc::Rc;

use crate::langs::oo::config::module_of;
use crate::langs::oo::eval::Vm;
use crate::langs::oo::program::{texts, Input, Program};
use crate::langs::oo::room::with_room;
use crate::langs::oo::routes::{run_setup, Dialect, Web};
use crate::langs::oo::values::Values;
use crate::langs::silent::{self, mark, Mark};
use crate::langs::{Found, LanguageReader, RepoFiles};

/// What only stands in a program that serves something.
const MARKS: &[Mark] = &[
    mark("Spring", "SpringApplication.run(", &[]),
    mark("Spring", "runApplication<", &[]),
    mark("Micronaut", "Micronaut.run(", &[]),
    mark("Micronaut", "Micronaut.build(", &[]),
    mark("Quarkus", "Quarkus.run(", &[]),
    mark("Dropwizard", "io.dropwizard.core.Application", &[]),
    mark("Dropwizard", "io.dropwizard.Application", &[]),
    mark("Jersey", "extends ResourceConfig", &[]),
    mark("Play", "import play.mvc.Controller", &[]),
    mark("A servlet", "extends HttpServlet", &[]),
    mark("Ktor", "embeddedServer(", &["ktor"]),
    mark("Ktor", "io.ktor.server.routing", &["ktor"]),
    mark("Javalin", "Javalin.create", &["javalin"]),
    mark("Vert.x Web", "Router.router(", &["vertx"]),
    mark("http4k", "org.http4k.server", &["http4k"]),
    mark("Jooby", "extends Jooby", &["jooby"]),
    mark("Jooby", "io.jooby.kt.runApp", &["jooby"]),
    mark("Hexagon", "com.hexagonkt.http.server", &["hexagon"]),
    mark("Helidon", "io.helidon.webserver.WebServer", &["helidon"]),
    mark("Spark", "import static spark.Spark", &["spark"]),
];

pub(crate) struct JvmReader;

impl LanguageReader for JvmReader {
    fn name(&self) -> &'static str {
        "Java, Kotlin"
    }

    fn applies(&self, repo: &RepoFiles) -> bool {
        !repo.sources(&["java", "kt"]).is_empty() || repo.paths().any(play::is_routes_file)
    }

    fn read(&self, repo: &RepoFiles) -> Found {
        let input = Input::gather(repo, &["java", "kt"]);
        let load = |wanted: fn(&str) -> bool| -> Vec<(String, String)> {
            repo.paths()
                .filter(|p| wanted(p))
                .filter_map(|p| Some((p.to_owned(), repo.text(p)?)))
                .collect()
        };
        let routes = load(play::is_routes_file);
        let includes = routes.iter().any(|(_, text)| text.contains("->"));
        let builds = Builds {
            files: load(is_build_file),
            scala: match includes {
                true => texts(repo, &["scala"]),
                false => Vec::new(),
            },
            designs: contract::designs(repo),
        };
        let web = builds.any("spring-boot-starter-web")
            || input
                .sources
                .iter()
                .any(|(_, t)| t.contains("org.springframework.web"));
        let sources = input.sources.iter().map(|(f, t)| (f.as_str(), t.as_str()));
        let mut uses = silent::uses(sources, MARKS);
        if !web {
            // A Spring program without the part for the web serves nothing.
            uses.retain(|u| !u.is("Spring"));
        }
        let mut found = with_room(|| read(input, &builds, &routes));
        silent::tell(&mut found, uses);
        found
    }
}

fn is_build_file(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    matches!(
        name,
        "pom.xml" | "build.gradle" | "build.gradle.kts" | "web.xml" | "libs.versions.toml"
    )
}

/// Build files and servlet descriptors, which name the libraries in use.
pub(crate) struct Builds {
    files: Vec<(String, String)>,
    /// Where a routes file of Play includes routers: those written in Scala.
    scala: Vec<(String, String)>,
    /// OpenAPI files a build may generate interfaces from.
    designs: Vec<contract::Design>,
}

impl Builds {
    /// Whether a build file of the module around a source file, or of a folder
    /// above it, names a library.
    fn has(&self, file: &str, library: &str) -> bool {
        self.files.iter().any(|(rel, text)| {
            let dir = rel.rsplit_once('/').map_or("", |(d, _)| d);
            (dir.is_empty() || file.starts_with(&format!("{dir}/"))) && text.contains(library)
        })
    }

    fn any(&self, library: &str) -> bool {
        self.files.iter().any(|(_, text)| text.contains(library))
    }

    /// The path a `web.xml` maps the resource servlet to.
    fn servlet_path(&self, file: &str) -> Option<String> {
        let module = module_of(file);
        let (_, xml) = self
            .files
            .iter()
            .find(|(rel, _)| rel.ends_with("web.xml") && module_of(rel) == module)?;
        for part in xml.split("<servlet-mapping>").skip(1) {
            let part = part.split("</servlet-mapping>").next().unwrap_or(part);
            let name = between(part, "<servlet-name>", "</servlet-name>")?;
            let pattern = between(part, "<url-pattern>", "</url-pattern>")?;
            let class = servlet_class(xml, name).unwrap_or(name);
            let ours = [
                "ServletContainer",
                "HttpServletDispatcher",
                "ws.rs.core.Application",
            ];
            if ours.iter().any(|n| class.contains(n)) {
                return Some(
                    pattern
                        .trim_end_matches('*')
                        .trim_end_matches('/')
                        .to_owned(),
                );
            }
        }
        None
    }

    /// Paths and classes of every servlet a `web.xml` maps.
    fn servlets(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (_, xml) in self
            .files
            .iter()
            .filter(|(rel, _)| rel.ends_with("web.xml"))
        {
            for part in xml.split("<servlet-mapping>").skip(1) {
                let part = part.split("</servlet-mapping>").next().unwrap_or(part);
                let Some(name) = between(part, "<servlet-name>", "</servlet-name>") else {
                    continue;
                };
                let Some(class) = servlet_class(xml, name) else {
                    continue;
                };
                for pattern in part.split("<url-pattern>").skip(1) {
                    let pattern = pattern.split("</url-pattern>").next().unwrap_or("").trim();
                    out.push((pattern.to_owned(), class.to_owned()));
                }
            }
        }
        out
    }
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let rest = &text[text.find(open)? + open.len()..];
    Some(rest[..rest.find(close)?].trim())
}

fn servlet_class<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    xml.split("<servlet>").skip(1).find_map(|part| {
        let part = part.split("</servlet>").next().unwrap_or(part);
        (between(part, "<servlet-name>", "</servlet-name>")? == name)
            .then(|| between(part, "<servlet-class>", "</servlet-class>"))
            .flatten()
    })
}

/// The path settings put in front of the routes of a framework.
fn base(prog: &Program, framework: &str, file: &str) -> Option<String> {
    match framework {
        "ktor" => prog.config.first(file, &["ktor.deployment.rootPath"]),
        "spring" => spring::base(prog, file),
        "quarkus" => jaxrs::base(prog, file),
        "micronaut" => micronaut::base(prog, file),
        "play" => play::base(prog, file),
        "jooby" => prog
            .config
            .first(file, &["server.contextPath", "application.path"]),
        _ => None,
    }
}

fn read(input: Input, builds: &Builds, routes: &[(String, String)]) -> Found {
    let prog = Program::load(input.sources, input.config);
    let vm = Vm::new(&prog);
    let dialects: Vec<Rc<dyn Dialect>> = vec![
        Rc::new(Values),
        Rc::new(koin::Koin),
        Rc::new(ktor::Ktor),
        Rc::new(http4k::Http4k),
        Rc::new(jooby::Jooby),
        Rc::new(hexagon::Hexagon),
        Rc::new(javalin::Javalin),
        Rc::new(spark::Spark),
        Rc::new(vertx::Vertx),
        Rc::new(helidon::Helidon),
        Rc::new(play::Play),
        Rc::new(security::Security),
        Rc::new(spring_fn::SpringFn),
        Rc::new(spring::Setup),
        Rc::new(jaxrs::Setup),
        Rc::new(micronaut::Builder),
        Rc::new(servlet::Servlet),
    ];
    let mut web = Web::new(&prog, dialects);
    web.base = base;
    let w = &mut web;
    run_setup(w, &vm);
    security::settle(w);
    spring::read(w, &vm, builds);
    jaxrs::read(w, &vm, builds);
    quarkus::read(w, &vm);
    micronaut::read(w, &vm, builds);
    contract::read(w, &vm, builds);
    play::read(w, &vm, routes, &builds.scala);
    mvc::leftovers(w, &vm);
    generic::read(w, &vm, builds);
    web.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::langs::oo::testing::{auth, body, java, params, statuses};

    #[test]
    fn a_descriptor_maps_servlets() {
        let xml = "<web-app><servlet><servlet-name>api</servlet-name><servlet-class>org.glassfish.jersey.servlet.ServletContainer</servlet-class></servlet><servlet-mapping><servlet-name>api</servlet-name><url-pattern>/rest/*</url-pattern></servlet-mapping></web-app>";
        let builds = Builds {
            files: vec![("src/main/webapp/WEB-INF/web.xml".to_owned(), xml.to_owned())],
            scala: Vec::new(),
            designs: Vec::new(),
        };
        assert_eq!(
            builds.servlet_path("src/main/java/A.java").as_deref(),
            Some("/rest")
        );
        assert_eq!(builds.servlets().len(), 1);
    }

    #[test]
    fn packages_may_have_the_name_of_a_test_folder() {
        let class = |name: &str| {
            format!(
                "import org.springframework.web.bind.annotation.*;\n@RestController class {name} {{ @GetMapping(\"/{name}\") int a() {{ return 1; }} }}\n"
            )
        };
        let api = java(&[
            (
                "app/src/main/java/com/acme/vendor/test/One.java",
                &class("One"),
            ),
            ("src/main/kotlin/spec/Two.java", &class("Two")),
            ("src/integrationTest/java/acme/Three.java", &class("Three")),
            ("src/test/java/acme/Four.java", &class("Four")),
            ("vendor/src/main/java/acme/Five.java", &class("Five")),
        ]);
        assert_eq!(api.lines(), ["GET /One", "GET /Two"]);
    }

    #[test]
    fn spring_controllers_in_kotlin() {
        let api = java(&[(
            "src/main/kotlin/a/Boats.kt",
            r#"
package a

import kotlinx.coroutines.flow.Flow
import org.springframework.http.HttpStatus
import org.springframework.http.ResponseEntity
import org.springframework.web.bind.annotation.*
import reactor.core.publisher.Mono

data class Boat(val id: Long, val name: String, val crew: List<String> = emptyList(), val note: String?)

private const val ROOT = "/boats"

@RestController
@RequestMapping(ROOT)
class BoatController(private val boats: BoatStore) {
    @GetMapping
    fun all(@RequestParam(defaultValue = "0") page: Int, @RequestParam sort: String?): Flow<Boat> = boats.all(page)

    @GetMapping("/{id}")
    suspend fun one(@PathVariable id: Long): ResponseEntity<Boat> =
        boats.find(id)?.let { ResponseEntity.ok(it) } ?: ResponseEntity.notFound().build()

    @PostMapping("$ROOT-new", consumes = ["application/json"])
    @ResponseStatus(HttpStatus.CREATED)
    fun add(@RequestBody boat: Boat): Mono<Boat> = boats.save(boat)

    @DeleteMapping("/{id}")
    fun remove(@PathVariable("id") key: Long) { boats.remove(key) }
}

interface BoatStore {
    fun all(page: Int): Flow<Boat>
    suspend fun find(id: Long): Boat?
    fun save(boat: Boat): Mono<Boat>
    fun remove(id: Long)
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /boats/{id}",
                "GET /boats",
                "GET /boats/{id}",
                "POST /boats/boats-new"
            ]
        );
        let all = api.op("GET /boats");
        assert_eq!(params(all), ["query page integer", "query sort string"]);
        assert_eq!(statuses(all), ["200 application/json array"]);
        let one = api.op("GET /boats/{id}");
        assert_eq!(params(one), ["path id integer!"]);
        assert_eq!(statuses(one), ["200 application/json BoatResponse", "404"]);
        let add = api.op("POST /boats/boats-new");
        assert_eq!(body(add), "application/json Boat!");
        assert_eq!(statuses(add), ["201 application/json BoatResponse"]);
        assert_eq!(statuses(api.op("DELETE /boats/{id}")), ["200"]);
        let boat = api.schema("Boat");
        assert_eq!(boat["required"], serde_json::json!(["id", "name"]));
    }

    #[test]
    fn micronaut_and_quarkus_in_kotlin() {
        let api = java(&[(
            "src/main/kotlin/a/Kites.kt",
            r#"
package a

import io.micronaut.http.HttpResponse
import io.micronaut.http.annotation.*
import io.micronaut.security.annotation.Secured
import io.micronaut.security.rules.SecurityRule

data class Kite(val id: Int, val tail: Double)

@Controller("/kites")
@Secured(SecurityRule.IS_ANONYMOUS)
class KiteController {
    @Get("/{id}{?wind}")
    fun one(id: Int, wind: String?): Kite? = null

    @Post
    fun add(@Body kite: Kite): HttpResponse<Kite> = HttpResponse.created(kite)
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /kites/{id}", "POST /kites"]);
        let one = api.op("GET /kites/{id}");
        assert_eq!(params(one), ["path id integer!", "query wind string"]);
        assert_eq!(statuses(one), ["200 application/json Kite", "404 ?"]);
        assert_eq!(auth(one), "none");
        assert_eq!(
            statuses(api.op("POST /kites")),
            ["201 application/json Kite"]
        );

        let api = java(&[(
            "src/main/kotlin/a/Reefs.kt",
            r#"
package a

import io.smallrye.mutiny.Uni
import jakarta.annotation.security.RolesAllowed
import jakarta.ws.rs.*
import jakarta.ws.rs.core.MediaType
import jakarta.ws.rs.core.Response
import org.jboss.resteasy.reactive.RestResponse

class Reef { var id: Long? = null; lateinit var name: String }

@Path("/reefs")
@Produces(MediaType.APPLICATION_JSON)
@Consumes(MediaType.APPLICATION_JSON)
class ReefResource {
    @GET
    @Path("{id: \\d+}")
    fun one(@PathParam("id") id: Long, @QueryParam("deep") @DefaultValue("false") deep: Boolean): Uni<Reef> = TODO()

    @POST
    @RolesAllowed("diver")
    fun add(reef: Reef): Response = Response.status(Response.Status.CREATED).entity(reef).build()
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /reefs/{id}", "POST /reefs"]);
        let one = api.op("GET /reefs/{id}");
        assert_eq!(params(one), ["path id integer!", "query deep boolean"]);
        assert_eq!(statuses(one), ["200 application/json Reef"]);
        let add = api.op("POST /reefs");
        assert_eq!(body(add), "application/json Reef!");
        assert_eq!(
            statuses(add),
            ["201 application/json Reef", "400", "401", "403"]
        );
        assert_ne!(auth(add), "none");
    }

    #[test]
    fn javalin_and_vertx_in_kotlin() {
        let api = java(&[(
            "src/main/kotlin/a/App.kt",
            r#"
package a

import io.javalin.Javalin
import io.javalin.apibuilder.ApiBuilder.*
import io.javalin.http.Context
import io.javalin.http.HttpStatus
import io.javalin.http.bodyAsClass

data class Lamp(val id: Int, val lit: Boolean)

object Lamps {
    fun one(ctx: Context) {
        val id = ctx.pathParam("id").toInt()
        ctx.json(Lamp(id, true))
    }
}

fun main() {
    val app = Javalin.create { config ->
        config.router.apiBuilder {
            path("lamps") {
                get("{id}", Lamps::one)
                post { ctx ->
                    val lamp = ctx.bodyAsClass<Lamp>()
                    ctx.status(HttpStatus.CREATED).json(lamp)
                }
            }
        }
    }.start(7070)
    app.get("/up") { it.result("ok") }
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /lamps/{id}", "GET /up", "POST /lamps"]);
        assert_eq!(statuses(api.op("GET /up")), ["200 text/plain string"]);
        assert_eq!(
            statuses(api.op("GET /lamps/{id}")),
            ["200 application/json Lamp"]
        );
        let add = api.op("POST /lamps");
        assert_eq!(body(add), "application/json Lamp!");
        assert_eq!(statuses(add), ["201 application/json Lamp"]);

        let api = java(&[(
            "src/main/kotlin/a/Main.kt",
            r#"
package a

import io.vertx.core.json.JsonObject
import io.vertx.ext.web.Router
import io.vertx.ext.web.handler.BodyHandler
import io.vertx.kotlin.coroutines.CoroutineVerticle
import io.vertx.kotlin.core.json.json
import io.vertx.kotlin.core.json.obj

class Main : CoroutineVerticle() {
    override suspend fun start() {
        val router = Router.router(vertx)
        router.route().handler(BodyHandler.create())
        router.get("/bees/:id").handler { ctx ->
            val id = ctx.pathParam("id")
            ctx.json(json { obj("id" to id) })
        }
        router.post("/bees").handler { ctx ->
            val bee = ctx.body().asPojo(Bee::class.java)
            ctx.response().setStatusCode(201).end()
        }
        vertx.createHttpServer().requestHandler(router).listen(8080)
    }
}

data class Bee(val name: String)
"#,
        )]);
        assert_eq!(api.lines(), ["GET /bees/{id}", "POST /bees"]);
        let add = api.op("POST /bees");
        assert_eq!(body(add), "application/json Bee!");
        assert_eq!(statuses(add), ["201"]);
        assert_eq!(params(api.op("GET /bees/{id}")), ["path id string!"]);
    }
}
