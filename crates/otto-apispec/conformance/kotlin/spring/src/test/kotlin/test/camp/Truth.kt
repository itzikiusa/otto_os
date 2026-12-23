package test.camp

import java.io.File
import java.net.URI
import java.util.Optional
import java.util.function.Function
import kotlin.system.exitProcess
import org.springframework.boot.SpringBootVersion
import org.springframework.boot.runApplication
import org.springframework.core.io.Resource
import org.springframework.http.HttpMethod
import org.springframework.web.servlet.function.HandlerFunction
import org.springframework.web.servlet.function.RequestPredicate
import org.springframework.web.servlet.function.RequestPredicates
import org.springframework.web.servlet.function.RouterFunction
import org.springframework.web.servlet.function.RouterFunctions
import org.springframework.web.servlet.function.ServerRequest
import org.springframework.web.servlet.function.support.RouterFunctionMapping
import org.springframework.web.servlet.mvc.method.annotation.RequestMappingHandlerMapping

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
    val app = runApplication<CampApplication>("--server.port=0")
    val port = app.environment.getProperty("local.server.port")!!.toInt()
    app.getBean("requestMappingHandlerMapping", RequestMappingHandlerMapping::class.java).handlerMethods.forEach { (info, method) ->
        val kind = if (method.beanType.name.startsWith("test.")) "" else "implicit"
        for (path in info.patternValues) {
            info.methodsCondition.methods.ifEmpty { listOf("ANY") }.forEach { row(it, "/camp$path", kind) }
        }
    }
    app.getBean(RouterFunctionMapping::class.java).routerFunction!!.accept(Functions())
    // The document names the context path only in "servers".
    val doc = URI("http://127.0.0.1:$port/camp/v3/api-docs").toURL().readText()
    File("openapi.json").writeText(doc.replace("{*rest}", "{rest}").replace(Regex("\"(/[^\"]*)\":\\{(?=\"(get|put|post|patch|delete|head|options)\")"), "\"/camp$1\":{"))
    write("Spring (Kotlin)", "Spring Boot ${SpringBootVersion.getVersion()}",
        "RequestMappingHandlerMapping and RouterFunctionMapping of the running application, plus its springdoc OpenAPI document; every route called",
        port, "--openapi", "openapi.json")
}

/** Walks the routes of the router DSL with the framework's own visitors. */
private class Functions : RouterFunctions.Visitor {
    private val prefix = ArrayDeque<String>()

    private class Read : RequestPredicates.Visitor {
        val methods = mutableListOf<String>()
        var path = ""
        override fun method(methods: Set<HttpMethod>) { this.methods += methods.map { it.name() } }
        override fun path(pattern: String) { if (path != pattern) path += pattern }
        @Deprecated("") override fun pathExtension(extension: String) = Unit
        override fun header(name: String, value: String) = Unit
        override fun param(name: String, value: String) = Unit
        override fun version(version: String) = Unit
        override fun startAnd() = Unit
        override fun and() = Unit
        override fun endAnd() = Unit
        override fun startOr() = Unit
        override fun or() = Unit
        override fun endOr() = Unit
        override fun startNegate() = Unit
        override fun endNegate() = Unit
        override fun unknown(predicate: RequestPredicate) = Unit
    }

    private fun read(predicate: RequestPredicate) = Read().also { predicate.accept(it) }

    override fun startNested(predicate: RequestPredicate) { prefix.addLast(read(predicate).path) }
    override fun endNested(predicate: RequestPredicate) { prefix.removeLast() }
    override fun route(predicate: RequestPredicate, handler: HandlerFunction<*>) {
        val found = read(predicate)
        found.methods.forEach { row(it, "/camp" + prefix.joinToString("") + found.path) }
    }
    override fun resources(lookup: Function<ServerRequest, Optional<Resource>>) = Unit
    override fun attributes(attributes: Map<String, Any>) = Unit
    override fun unknown(routerFunction: RouterFunction<*>) = Unit
}
