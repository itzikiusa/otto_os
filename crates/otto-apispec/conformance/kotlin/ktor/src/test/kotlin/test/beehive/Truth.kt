package test.beehive

import io.ktor.server.application.Application
import io.ktor.server.engine.embeddedServer
import io.ktor.server.netty.Netty
import io.ktor.server.routing.HttpMethodRouteSelector
import io.ktor.server.routing.PathSegmentConstantRouteSelector
import io.ktor.server.routing.PathSegmentOptionalParameterRouteSelector
import io.ktor.server.routing.PathSegmentParameterRouteSelector
import io.ktor.server.routing.PathSegmentTailcardRouteSelector
import io.ktor.server.routing.PathSegmentWildcardRouteSelector
import io.ktor.server.routing.RoutingNode
import io.ktor.server.routing.RoutingRoot
import io.ktor.server.routing.getAllRoutes
import io.ktor.server.routing.routingRoot
import kotlinx.coroutines.runBlocking
import java.io.File
import kotlin.system.exitProcess

/** Starts the application, writes its own route tree and calls every route. */
fun main() {
    lateinit var app: Application
    val server = embeddedServer(Netty, port = 0, host = "127.0.0.1") { beehive(); app = this }.start()
    val rows = app.routingRoot.getAllRoutes().map { route ->
        var method = "ANY"
        val path = StringBuilder()
        generateSequence(route) { it.parent as RoutingNode? }.toList().asReversed().forEach { node ->
            when (val s = node.selector) {
                is HttpMethodRouteSelector -> method = s.method.value
                is PathSegmentConstantRouteSelector -> path.append('/').append(s.value)
                is PathSegmentParameterRouteSelector -> path.append("/${s.prefix.orEmpty()}{${s.name}}${s.suffix.orEmpty()}")
                is PathSegmentOptionalParameterRouteSelector -> path.append("/{${s.name}?}")
                is PathSegmentTailcardRouteSelector -> path.append("/{${s.name}...}")
                is PathSegmentWildcardRouteSelector -> path.append("/*")
                else -> Unit
            }
        }
        val kind = if (path.startsWith("/static/")) "static" else if (path.toString() == "/live") "websocket" else ""
        "$method\t${path.ifEmpty { "/" }}\t$kind"
    }
    File("routes.tsv").writeText(rows.joinToString("\n", postfix = "\n"))
    val port = runBlocking { server.engine.resolvedConnectors().first().port }
    val code = ProcessBuilder("python3", "routes_to_truth.py", "routes.tsv", "truth.json", "Ktor", "3.6.3",
        "routingRoot.getAllRoutes() of the running application; every route called", "--base", "http://127.0.0.1:$port").inheritIO().start().waitFor()
    exitProcess(code)
}
