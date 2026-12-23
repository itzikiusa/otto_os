package test.bakehouse

import com.fasterxml.jackson.annotation.JsonProperty
import org.http4k.core.Body
import org.http4k.core.Method.GET
import org.http4k.core.Method.PATCH
import org.http4k.core.Method.POST
import org.http4k.core.Method.PUT
import org.http4k.core.MultipartFormBody
import org.http4k.core.Request
import org.http4k.core.Response
import org.http4k.core.Status.Companion.BAD_REQUEST
import org.http4k.core.Status.Companion.CREATED
import org.http4k.core.Status.Companion.NOT_FOUND
import org.http4k.core.Status.Companion.OK
import org.http4k.core.body.form
import org.http4k.core.cookie.cookie
import org.http4k.core.with
import org.http4k.format.Jackson.auto
import org.http4k.lens.Header
import org.http4k.lens.Path
import org.http4k.lens.Query
import org.http4k.lens.int
import org.http4k.lens.long
import org.http4k.routing.RoutingHttpHandler
import org.http4k.routing.bind
import org.http4k.routing.routes

data class Loaf(val id: Long, val name: String, @JsonProperty("oven_no") val oven: Int, val layers: List<Layer>)

data class Layer(val flour: String, val grams: Double)

private val loafLens = Body.auto<Loaf>().toLens()
private val loavesLens = Body.auto<List<Loaf>>().toLens()
private val page = Query.int().defaulted("page", 1)
private val trace = Header.optional("X-Trace-Id")
private val loafId = Path.long().of("loafId")

fun loafRoutes(): RoutingHttpHandler = routes(
    "/" bind GET to ::list,
    "/" bind POST to ::bake,
    "/{loafId}" bind routes(
        GET to ::show,
        PUT to { request -> Response(OK).with(loafLens of loafLens(request)) },
    ),
    "/{loafId}/name" bind PATCH to { request -> Response(OK).body(request.form("name").orEmpty()) },
    "/{loafId}/photo" bind POST to ::photo,
)

private fun list(request: Request): Response {
    val kind = request.query("kind") ?: "any"
    return Response(OK)
        .header("X-Seen", trace(request) + request.cookie("theme")?.value)
        .with(loavesLens of listOf(sample(page(request).toLong(), kind)))
}

private fun bake(request: Request) = loafLens(request).let { Response(CREATED).with(loafLens of it) }

private fun show(request: Request): Response {
    val id = loafId(request)
    return if (id == 0L) Response(NOT_FOUND) else Response(OK).with(loafLens of sample(id, "rye"))
}

private fun photo(request: Request): Response {
    val file = MultipartFormBody.from(request).file("photo") ?: return Response(BAD_REQUEST)
    return Response(CREATED).body(file.filename)
}

private fun sample(id: Long, name: String) = Loaf(id, name, 2, listOf(Layer("rye", 250.5)))
