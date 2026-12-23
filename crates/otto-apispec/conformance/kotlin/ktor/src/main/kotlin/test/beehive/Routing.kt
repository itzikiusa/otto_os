package test.beehive

import io.ktor.http.ContentType
import io.ktor.http.HttpMethod
import io.ktor.http.HttpStatusCode
import io.ktor.server.application.Application
import io.ktor.server.application.call
import io.ktor.server.auth.authenticate
import io.ktor.server.http.content.staticResources
import io.ktor.server.request.httpMethod
import io.ktor.server.request.receive
import io.ktor.server.response.respond
import io.ktor.server.response.respondBytes
import io.ktor.server.response.respondRedirect
import io.ktor.server.response.respondText
import io.ktor.server.routing.accept
import io.ktor.server.routing.delete
import io.ktor.server.routing.get
import io.ktor.server.routing.head
import io.ktor.server.routing.header
import io.ktor.server.routing.method
import io.ktor.server.routing.options
import io.ktor.server.routing.param
import io.ktor.server.routing.patch
import io.ktor.server.routing.post
import io.ktor.server.routing.put
import io.ktor.server.routing.route
import io.ktor.server.routing.routing
import io.ktor.server.websocket.webSocket
import kotlinx.serialization.Serializable

const val API = "/api"

@Serializable
data class Harvest(val id: Long, val grams: Int, val note: String? = null, val tags: List<String> = emptyList())

@Serializable
data class HarvestDraft(val grams: Int, val note: String? = null)

@Serializable
data class Failure(val message: String)

fun Application.configureRouting() {
    routing {
        get("/") { call.respondText("bees") }
        get("/health") { call.respond(HttpStatusCode.OK, "ok") }
        head("/health") { call.respond(HttpStatusCode.OK) }
        options("/health") { call.respond(HttpStatusCode.NoContent) }

        // Any method.
        route("/echo") {
            handle { call.respondText(call.request.httpMethod.value) }
        }
        // A method that has no helper of its own.
        route("/cache", HttpMethod("PURGE")) {
            handle { call.respond(HttpStatusCode.NoContent) }
        }
        method(HttpMethod.Trace) {
            route("trace") { handle { call.respond(HttpStatusCode.OK) } }
        }

        // Optional, tail and wildcard segments, and text around a parameter.
        get("/honey/{kind?}") { call.respondText(call.parameters["kind"] ?: "all") }
        get("/files/{path...}") { call.respondText(call.parameters.getAll("path")!!.joinToString("/")) }
        get("/frames/*/photo") { call.respondText("photo") }
        get("/exports/{name}.csv") { call.respondText(call.parameters["name"]!!, ContentType.Text.CSV) }

        route(API) {
            route("v1") {
                harvestRoutes()
                authenticate("keeper") {
                    post("/harvests") {
                        val draft = call.receive<HarvestDraft>()
                        call.respond(HttpStatusCode.Created, Harvest(1, draft.grams, draft.note))
                    }
                    authenticate("staff", optional = true) {
                        delete("/harvests/{harvestId}") { call.respond(HttpStatusCode.NoContent) }
                    }
                }
            }
        }

        // The same path, told apart by header, query parameter or Accept.
        route("/reports") {
            header("X-Kind", "short") { get { call.respondText("short") } }
            param("year") { get("yearly") { call.respondText(call.parameters["year"]!!) } }
            accept(ContentType.Application.Json) { get("summary") { call.respond(Failure("none")) } }
        }

        webSocket("/live") { }
        staticResources("/static", "static")
        get("/old") { call.respondRedirect("/", permanent = true) }
        get(System.getenv("FEED_PATH") ?: "/feed.xml") { call.respondBytes(ByteArray(0)) }
        post(System.getenv("APP_HOOK_PATH")) { call.respond(HttpStatusCode.NoContent) }
    }
}
