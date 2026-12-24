package test.canal

import com.hexagontk.http.handlers.HttpHandler
import com.hexagontk.http.handlers.OnHandler
import com.hexagontk.http.handlers.PathHandler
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
fun main() {
    walk(canal, "")
    val server = server(0).apply { start() }
    write("Hexagon", "4.3.4", "PathHandler.handlers of the running application (predicates with methods and pattern); every route called", server.runtimePort)
}

private fun walk(handler: HttpHandler, prefix: String) {
    val predicate = handler.handlerPredicate
    val pattern = (prefix.trimEnd('/') + predicate.pathPattern.pattern).ifEmpty { "/" }
    if (handler is PathHandler) handler.handlers.forEach { walk(it, pattern) }
    if (handler !is OnHandler) return
    predicate.methods.map { it.name }.ifEmpty { listOf("ANY") }.forEach { row(it, pattern, if (pattern.startsWith("/assets/")) "static" else "") }
}
