package test.clinic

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
    val app = clinic().start("127.0.0.1", 0)
    for (parsed in app.unsafe.internalRouter.allHttpHandlers()) {
        val endpoint = parsed.endpoint
        if (!endpoint.method.isHttpMethod) continue // before, after
        row(endpoint.method.name(), "/" + endpoint.path.trim('/').replace(Regex("<(\\w+)>"), "{$1...}"))
    }
    row("GET", "/assets/**", "static")
    write("Javalin (Kotlin)", "7.3.0", "the endpoints in the router of the running application (unsafe.internalRouter.allHttpHandlers()); every route called", app.port())
}
