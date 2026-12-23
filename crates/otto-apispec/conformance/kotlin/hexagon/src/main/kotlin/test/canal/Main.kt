package test.canal

import com.fasterxml.jackson.annotation.JsonProperty
import com.fasterxml.jackson.module.kotlin.jacksonObjectMapper
import com.fasterxml.jackson.module.kotlin.readValue
import com.hexagontk.core.media.APPLICATION_JSON
import com.hexagontk.core.urlOf
import com.hexagontk.http.handlers.Get
import com.hexagontk.http.handlers.HandlerBuilder
import com.hexagontk.http.handlers.HttpContext
import com.hexagontk.http.handlers.path
import com.hexagontk.http.model.ContentType
import com.hexagontk.http.model.Headers
import com.hexagontk.http.model.Field
import com.hexagontk.http.model.HttpMethod
import com.hexagontk.http.server.HttpServer
import com.hexagontk.http.server.HttpServerSettings
import com.hexagontk.http.server.callbacks.UrlCallback
import com.hexagontk.http.server.jetty.JettyServletHttpServer
import com.hexagontk.http.server.serve
import java.net.InetAddress

data class Boat(val id: Long, val name: String, @JsonProperty("lock_no") val lock: Int, val crew: List<Sailor>)

data class Sailor(val name: String, val hours: Double)

private val json = ContentType(APPLICATION_JSON)
private val mapper = jacksonObjectMapper()

/** Handlers can be values too. */
private val locks = path(
    handlers = listOf(
        Get { ok(mapper.writeValueAsString(listOf(1, 2)), contentType = json) },
        Get("/{lockNo}") { ok(mapper.writeValueAsString(mapOf("lock" to pathParameters.getValue("lockNo").toInt())), contentType = json) },
    ),
)

val canal = path {
    get { ok("canal") }
    path("/api") {
        path("/boats") { boats() }
        path("/locks", locks)
    }
    filter("/staff/*") {
        if (request.headers["authorization"]?.text == "Bearer letmein") next()
        else unauthorized(headers = Headers(Field("www-authenticate", "Bearer")))
    }
    get("/staff/rota") { send(204) }
    head("/probe") { send(204) }
    options("/probe") { send(204) }
    trace("/trace") { send(204) }
    on(setOf(HttpMethod.PUT, HttpMethod.PATCH), "/level") { send(204) }
    get("/years/{year}/months/{month}") { ok(pathParameters.getValue("year") + pathParameters["month"]) }
    get("/files/*") { ok("file") }
    get("/assets/*", UrlCallback(urlOf("classpath:public")))
    listOf("north", "south").forEach { bank -> get("/banks/$bank") { ok(bank) } }
    post(System.getenv("APP_HOOK_PATH")) { send(204) }
}

private fun HandlerBuilder.boats() {
    get {
        val name = queryParameters["name"]?.text ?: "any"
        val page = queryParameters["page"]?.text?.toLong() ?: 1
        val seen = Headers(Field("x-seen", request.headers["x-trace-id"]?.text + request.cookiesMap()["theme"]?.value))
        ok(mapper.writeValueAsString(listOf(sample(page, name))), headers = seen, contentType = json)
    }
    post {
        val boat = mapper.readValue<Boat>(request.bodyString())
        created(mapper.writeValueAsString(boat), contentType = json)
    }
    get("/{boatId}") {
        val id = pathParameters.getValue("boatId").toLong()
        if (id == 0L) notFound("no such boat") else ok(mapper.writeValueAsString(sample(id, "Ark")), contentType = json)
    }
    put("/{boatId}/name") { rename() }
    delete("/{boatId}") { send(204) }
    post("/{boatId}/photo") {
        val photo = partsMap["photo"] ?: return@post badRequest("photo missing")
        created(photo.submittedFileName ?: "")
    }
}

private fun HttpContext.rename(): HttpContext =
    ok(mapper.writeValueAsString(mapOf("name" to formParameters["name"]?.text)), contentType = json)

private fun sample(id: Long, name: String) = Boat(id, name, 2, listOf(Sailor("Ann", 7.5)))

fun server(port: Int): HttpServer =
    HttpServer(JettyServletHttpServer(), canal, HttpServerSettings(InetAddress.getLoopbackAddress(), port))

fun main() {
    server(2010).start()
}
