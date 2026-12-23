package test.bakehouse

import org.http4k.core.Body
import org.http4k.core.Filter
import org.http4k.core.Method
import org.http4k.core.Method.DELETE
import org.http4k.core.Method.GET
import org.http4k.core.Method.HEAD
import org.http4k.core.Method.OPTIONS
import org.http4k.core.Method.POST
import org.http4k.core.Method.PUT
import org.http4k.core.Request
import org.http4k.core.Response
import org.http4k.core.Status.Companion.NOT_FOUND
import org.http4k.core.Status.Companion.NO_CONTENT
import org.http4k.core.Status.Companion.OK
import org.http4k.core.Status.Companion.UNAUTHORIZED
import org.http4k.core.then
import org.http4k.filter.ServerFilters
import org.http4k.routing.ResourceLoader
import org.http4k.routing.RoutingHttpHandler
import org.http4k.routing.bind
import org.http4k.routing.path
import org.http4k.routing.routes
import org.http4k.routing.static
import org.http4k.server.Undertow
import org.http4k.server.asServer

const val LOAVES = "/loaves"

val login = Filter { next ->
    { request ->
        if (request.header("Authorization") == "Bearer letmein") next(request)
        else Response(UNAUTHORIZED).header("WWW-Authenticate", "Bearer")
    }
}

val done = { _: Request -> Response(NO_CONTENT) }

fun bakehouse(): RoutingHttpHandler = ServerFilters.CatchLensFailure().then(
    routes(
        "/" bind GET to { Response(OK).body("bakehouse") },
        "/api" bind routes(
            LOAVES bind loafRoutes(),
            "/orders/{day}/{no:[0-9]+}" bind GET to { r: Request -> Response(OK).body(r.path("no")!!) },
        ),
        "/files/{path:.*}" bind GET to { r: Request -> Response(OK).body(r.path("path")!!) },
        "/probe" bind HEAD to done,
        "/probe" bind OPTIONS to done,
        "/purge" bind Method.PURGE to done,
        "/sizes" bind routes(GET to done, PUT to done),
        "/staff" bind login.then(
            routes(
                "/{staffId}" bind DELETE to done,
                "/rota" bind GET to done,
            ),
        ),
        "/secret" bind GET to login.then { Response(OK).body("flour") },
        "/contract" bind stockContract(),
        "/assets" bind static(ResourceLoader.Classpath("public")),
        routes(listOf("rye", "oat").map { "/flours/$it" bind GET to done }),
        System.getenv("APP_HOOK_PATH") bind POST to done,
    ),
)

fun main() {
    bakehouse().asServer(Undertow(9000)).start()
}
