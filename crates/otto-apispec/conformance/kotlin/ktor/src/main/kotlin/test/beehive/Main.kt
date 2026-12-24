package test.beehive

import io.ktor.serialization.kotlinx.json.json
import io.ktor.server.application.Application
import io.ktor.server.application.install
import io.ktor.server.auth.Authentication
import io.ktor.server.auth.UserIdPrincipal
import io.ktor.server.auth.basic
import io.ktor.server.auth.bearer
import io.ktor.server.engine.embeddedServer
import io.ktor.server.netty.Netty
import io.ktor.server.plugins.contentnegotiation.ContentNegotiation
import io.ktor.server.resources.Resources
import io.ktor.server.websocket.WebSockets

fun main() {
    embeddedServer(Netty, port = 0, host = "127.0.0.1", module = Application::beehive).start(wait = true)
}

fun Application.beehive() {
    install(ContentNegotiation) { json() }
    install(Resources)
    install(WebSockets)
    install(Authentication) {
        bearer("keeper") {
            realm = "beehive"
            authenticate { if (it.token == "letmein") UserIdPrincipal("keeper") else null }
        }
        basic("staff") {
            validate { null }
        }
    }
    configureRouting()
    hiveModule()
}
