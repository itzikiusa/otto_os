package test.quarry

import io.vertx.core.Vertx
import io.vertx.ext.web.Router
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
    val verticle = QuarryVerticle(0)
    Vertx.vertx().deployVerticle(verticle).toCompletionStage().toCompletableFuture().get()
    walk(verticle.router, "")
    write("Vert.x Web (Kotlin)", "5.2.5", "Router.getRoutes() of the running router and its sub routers; every route called", verticle.bound, "--style", "colon")
}

private fun walk(router: Router, prefix: String) {
    for (route in router.routes) {
        val path = route.path ?: continue // a handler for every path
        val sub = route.subRouter
        if (sub != null) {
            walk(sub, prefix + path.trimEnd('*', '/'))
            continue
        }
        if (path == "/staff/" && route.methods() == null) continue // the login handler
        val kind = if (path.startsWith("/assets/")) "static" else ""
        val full = prefix + path + if (path.endsWith("/") && path.length > 1) "*" else ""
        val methods = route.methods()?.map { it.name() } ?: listOf(if (kind == "") "ANY" else "GET")
        methods.forEach { row(it, full, kind) }
    }
}
