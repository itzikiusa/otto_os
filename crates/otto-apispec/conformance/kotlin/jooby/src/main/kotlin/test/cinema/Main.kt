package test.cinema

import com.fasterxml.jackson.annotation.JsonProperty
import com.fasterxml.jackson.module.kotlin.jacksonObjectMapper
import io.jooby.Context
import io.jooby.MediaType
import io.jooby.Route
import io.jooby.StatusCode
import io.jooby.exception.UnauthorizedException
import io.jooby.jackson.JacksonModule
import io.jooby.kt.Kooby
import io.jooby.kt.body
import io.jooby.kt.runApp
import io.jooby.kt.to
import io.jooby.netty.NettyServer
import java.nio.file.Paths

data class Film(val id: Long, val title: String, @JsonProperty("run_minutes") val minutes: Int, val shows: List<Show>)

data class Show(val hall: String, val price: Double)

const val FILMS = "/films"

fun main(args: Array<String>) {
    runApp(args, NettyServer(), ::Cinema)
}

class Cinema : Kooby({
    contextPath = "/cinema"
    install(JacksonModule(jacksonObjectMapper()))

    get("/") { "cinema" }
    path("/api") {
        path(FILMS) {
            get("/") {
                val kind = ctx.query("kind").value("any")
                val page = ctx.query("page").intValue(1)
                ctx.setResponseHeader("X-Seen", ctx.header("X-Trace-Id").value("") + ctx.cookie("theme").value(""))
                listOf(sample(page.toLong(), kind))
            }
            post("/") {
                val film = ctx.body(Film::class)
                ctx.setResponseCode(StatusCode.CREATED)
                film
            }
            get("/{filmId}") {
                val id = ctx.path("filmId").longValue()
                if (id == 0L) ctx.send(StatusCode.NOT_FOUND) else sample(id, "Alien")
            }
            put("/{filmId:[0-9]+}", ::replace)
            patch("/{filmId}/title") { mapOf("title" to ctx.form("title").value()) }
            delete("/{filmId}") { ctx.send(StatusCode.NO_CONTENT) }
            post("/{filmId}/poster") {
                ctx.setResponseCode(201)
                ctx.file("poster").fileName
            }.consumes(MediaType.multipart)
        }
    }
    get("/years/{year}/{month}?") { ctx.path("year").value() }
    get("/files/*path") { ctx.path("path").value() }
    get("/any/*") { "any" }
    head("/probe") { ctx.send(StatusCode.NO_CONTENT) }
    options("/probe") { ctx.send(StatusCode.NO_CONTENT) }
    trace("/trace") { ctx.send(StatusCode.NO_CONTENT) }
    route("PUT", "/lights") { ctx.send(StatusCode.NO_CONTENT) }

    mount("/snacks", Snacks())
    mvc(TicketController_())
    routes {
        before(::login)
        get("/staff/rota") { ctx.send(StatusCode.NO_CONTENT) }
        delete("/staff/{name}") { ctx.send(StatusCode.NO_CONTENT) }
    }
    coroutine {
        get("/later") { mapOf("later" to true) }
    }
    listOf("red", "blue").forEach { hall ->
        get("/halls/$hall") { hall }
    }
    post(System.getenv("APP_HOOK_PATH")) { ctx.send(StatusCode.NO_CONTENT) }
    assets("/assets/*", Paths.get("public"))
})

class Snacks : Kooby({
    get("/") { listOf("popcorn") }
    get("/{snack}/price") { mapOf("price" to 2.5) }
})

private fun replace(ctx: Context): Film = ctx.body().to<Film>()

private fun login(ctx: Context) {
    if (ctx.header("Authorization").valueOrNull() != "Bearer letmein") {
        ctx.setResponseHeader("WWW-Authenticate", "Bearer")
        throw UnauthorizedException()
    }
}

private fun sample(id: Long, title: String) = Film(id, title, 117, listOf(Show("red", 9.5)))
