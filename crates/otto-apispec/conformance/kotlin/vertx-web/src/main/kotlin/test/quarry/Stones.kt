package test.quarry

import com.fasterxml.jackson.annotation.JsonProperty
import io.vertx.core.Vertx
import io.vertx.core.json.Json
import io.vertx.ext.web.Router
import io.vertx.ext.web.RoutingContext

data class Stone(val id: Long, val kind: String, @JsonProperty("pit_no") val pit: Int, val cuts: List<Cut>)

data class Cut(val shape: String, val tons: Double)

fun stones(vertx: Vertx): Router {
    val router = Router.router(vertx)
    router.get("/").handler(::list)
    router.post("/").handler { ctx ->
        val stone = ctx.body().asPojo(Stone::class.java)
        ctx.response().setStatusCode(201).putHeader("Content-Type", "application/json").end(Json.encode(stone))
    }
    router.get("/:stoneId").handler { ctx ->
        val id = ctx.pathParam("stoneId").toLong()
        if (id == 0L) ctx.fail(404) else ctx.json(sample(id, "slate"))
    }
    router.put("/:stoneId/kind").handler { ctx ->
        val kind = ctx.body().asJsonObject().getString("kind")
        ctx.json(mapOf("kind" to kind.uppercase()))
    }
    router.post("/:stoneId/photo").handler { ctx ->
        val photo = ctx.fileUploads().firstOrNull { it.name() == "photo" }
        if (photo == null) ctx.response().setStatusCode(400).end() else ctx.response().setStatusCode(201).end(photo.fileName())
    }
    return router
}

private fun list(ctx: RoutingContext) {
    val kind = ctx.queryParam("kind").firstOrNull() ?: "any"
    val page = ctx.request().getParam("page")?.toInt() ?: 1
    ctx.response().putHeader("X-Seen", ctx.request().getHeader("X-Trace-Id") + ctx.request().getCookie("theme")?.value)
    ctx.json(listOf(sample(page.toLong(), kind)))
}

private fun sample(id: Long, kind: String) = Stone(id, kind, 3, listOf(Cut("slab", 1.5)))
