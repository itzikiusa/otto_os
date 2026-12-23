package test.kiosk

import java.io.File
import kotlin.system.exitProcess
import spark.Spark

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
    Spark.port(0)
    Spark.ipAddress("127.0.0.1")
    kiosk()
    Spark.awaitInitialization()
    for (match in Spark.routes()) {
        System.err.println("LISTED ${match.httpMethod} ${match.matchUri}")
        val method = match.httpMethod.name
        if (method.startsWith("before") || method.startsWith("after")) continue
        row(method.uppercase(), match.matchUri)
    }
    write("Spark", "2.9.4", "Spark.routes() of the running application; every route called", Spark.port(), "--style", "colon")
}
