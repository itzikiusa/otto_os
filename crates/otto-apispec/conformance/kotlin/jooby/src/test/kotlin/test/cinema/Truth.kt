package test.cinema

import io.jooby.ServerOptions
import io.jooby.netty.NettyServer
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
    val app = Cinema()
    val server = NettyServer(ServerOptions().setPort(0).setHost("127.0.0.1"))
    server.start(app)
    for (route in app.routes) {
        // The patterns come without the context path. {name}?, {name:regex} are Jooby's own spelling, *name a rest of the path.
        val path = app.contextPath + route.pattern.replace("}?", "?}").replace(Regex("\\*(\\w+)$"), "{$1...}").replace(Regex("\\{(\\w+):[^}]*}"), "{$1}")
        row(route.method, path, if (route.pattern.startsWith("/assets/")) "static" else if (route.method == "WS") "websocket" else "")
    }
    write("Jooby", "4.7.0", "Jooby.getRoutes() of the running application; every route called", server.options.port)
}
