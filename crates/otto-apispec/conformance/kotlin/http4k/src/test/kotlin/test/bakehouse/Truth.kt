package test.bakehouse

import java.io.File
import java.net.URI
import kotlin.system.exitProcess
import org.http4k.server.Undertow
import org.http4k.server.asServer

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
fun main() {
    val app = bakehouse()
    val route = Regex("template=(.*) AND method == (\\w+)")
    for (matcher in app.routes) {
        val text = matcher.toString()
        val found = route.matchEntire(text)
        when {
            found != null -> row(found.groupValues[2], "/" + found.groupValues[1].replace(Regex("\\{(\\w+):\\.\\*}"), "{$1...}").replace(Regex("\\{(\\w+):[^}]*}"), "{$1}"))
            text.startsWith("static files at ") -> row("GET", text.removePrefix("static files at ") + "/**", "static")
            text.startsWith("/contract") -> row("GET", "/contract/openapi.json", "implicit") // its routes are in the document
            else -> error(text)
        }
    }
    val port = app.asServer(Undertow(0)).start().port()
    File("openapi.json").writeText(URI("http://127.0.0.1:$port/contract/openapi.json").toURL().readText())
    write("http4k", "6.61.0.0", "RoutingHttpHandler.routes of the running application plus the OpenAPI document of its contract; every route called",
        port, "--openapi", "openapi.json")
}
