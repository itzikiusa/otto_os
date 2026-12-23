package test.garden

import io.micronaut.core.version.VersionUtils
import io.micronaut.runtime.Micronaut
import io.micronaut.runtime.server.EmbeddedServer
import io.micronaut.web.router.Router
import io.micronaut.web.router.UriRouteInfo
import java.io.File
import kotlin.system.exitProcess

private val rows = mutableListOf<String>()

private fun row(method: Any, path: String, kind: String = "") {
    rows += "$method\t$path\t$kind"
}

private fun write(framework: String, version: String, how: String, port: Int, vararg more: String) {
    File("routes.tsv").writeText(rows.joinToString("\n", postfix = "\n"))
    val code = ProcessBuilder("python3", "routes_to_truth.py", "routes.tsv", "truth.json", framework, version, how, "--base", "http://127.0.0.1:$port", *more)
        .inheritIO().start().waitFor()
    exitProcess(code)
}

/** Starts the application, writes the route table that the framework itself holds, and calls every route. */
fun main(args: Array<String>) {
    val context = Micronaut.build(*args).packages("test.garden").properties(mapOf("micronaut.server.port" to -1, "micronaut.server.host" to "127.0.0.1")).start()
    val routes = context.getBean(Router::class.java).uriRoutes().toList().map { it as UriRouteInfo<*, *> }
    val gets = routes.filter { it.httpMethodName == "GET" }.map { it.uriMatchTemplate.toString() }.toSet()
    for (route in routes) {
        val template = route.uriMatchTemplate.toString()
        val twin = route.httpMethodName == "HEAD" && template in gets // every GET brings its HEAD
        row(route.httpMethodName, braces(template), if (route.declaringType.name.startsWith("test.") && !twin) "" else "implicit")
    }
    row("GET", "/pictures/**", "static")
    write("Micronaut (Kotlin)", VersionUtils.getMicronautVersion()!!, "Router.uriRoutes() of the running application; every route called", context.getBean(EmbeddedServer::class.java).port)
}

/** RFC 6570 to the plain form of routes_to_truth.py. */
private fun braces(template: String): String {
    val query = Regex("\\{\\?([^}]*)}").findAll(template).flatMap { it.groupValues[1].split(",") }.toList()
    val path = template.replace(Regex("\\{\\?[^}]*}"), "").replace(Regex("\\{/(\\w+)}"), "/{$1?}").replace(Regex("\\{\\+(\\w+)}"), "{$1...}")
    return path + if (query.isEmpty()) "" else query.joinToString("&", "?") { "$it={$it}" }
}
