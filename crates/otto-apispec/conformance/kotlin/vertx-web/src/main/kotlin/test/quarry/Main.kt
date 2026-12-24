package test.quarry

import com.fasterxml.jackson.module.kotlin.registerKotlinModule
import io.vertx.core.Vertx
import io.vertx.core.http.HttpMethod
import io.vertx.core.json.jackson.DatabindCodec
import io.vertx.ext.web.Router
import io.vertx.ext.web.RoutingContext
import io.vertx.ext.web.handler.BodyHandler
import io.vertx.ext.web.handler.StaticHandler
import io.vertx.kotlin.core.json.json
import io.vertx.kotlin.core.json.obj
import io.vertx.kotlin.coroutines.CoroutineRouterSupport
import io.vertx.kotlin.coroutines.CoroutineVerticle
import io.vertx.kotlin.coroutines.coAwait
import kotlinx.coroutines.delay

private const val API = "/api"

fun main() {
    Vertx.vertx().deployVerticle(QuarryVerticle())
}

class QuarryVerticle(private val port: Int = 8080) : CoroutineVerticle(), CoroutineRouterSupport {
    lateinit var router: Router
    var bound = 0

    override suspend fun start() {
        DatabindCodec.mapper().registerKotlinModule()
        router = Router.router(vertx).apply {
            route().handler(BodyHandler.create())
            get("/").handler { it.end("quarry") }
            route("$API/stones/*").subRouter(stones(vertx))
            route("/staff/*").handler(::login)
            get("/staff/rota").handler(::done)
            delete("/staff/:name").handler(::done)
            head("/probe").handler(::done)
            options("/probe").handler(::done)
            route(HttpMethod.PATCH, "/lift").handler(::done)
            route("/any").handler { ctx -> ctx.end(ctx.request().method().name()) }
            get("/files/*").handler { ctx -> ctx.end("file") }
            get("/pits/:pit/depth-:metres").handler { ctx ->
                ctx.json(json { obj("pit" to ctx.pathParam("pit"), "metres" to ctx.pathParam("metres").toIntOrNull()) })
            }
            get("/slow").coHandler { ctx ->
                delay(1)
                ctx.json(json { obj("slow" to true) }).coAwait()
            }
            route("/assets/*").handler(StaticHandler.create("webroot"))
            listOf("east", "west").forEach { side -> get("/gates/$side").handler(::done) }
            post(System.getenv("APP_HOOK_PATH")).handler(::done)
        }
        bound = vertx.createHttpServer().requestHandler(router).listen(port, "127.0.0.1").coAwait().actualPort()
    }

    private fun login(ctx: RoutingContext) {
        if (ctx.request().getHeader("Authorization") == "Bearer letmein") ctx.next()
        else ctx.response().setStatusCode(401).putHeader("WWW-Authenticate", "Bearer").end()
    }
}

fun done(ctx: RoutingContext) {
    ctx.response().setStatusCode(204).end()
}
