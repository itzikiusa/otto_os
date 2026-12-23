package test.beehive

import io.ktor.http.HttpStatusCode
import io.ktor.resources.Resource
import io.ktor.server.application.Application
import io.ktor.server.auth.authenticate
import io.ktor.server.resources.delete
import io.ktor.server.resources.get
import io.ktor.server.resources.post
import io.ktor.server.resources.put
import io.ktor.server.response.respond
import io.ktor.server.routing.Route
import io.ktor.server.routing.routing

@Resource("/hives")
class Hives(val sort: String? = "new") {
    @Resource("new")
    class New(val parent: Hives = Hives())

    @Resource("{id}")
    class ById(val parent: Hives = Hives(), val id: Long) {
        @Resource("queen")
        class Queen(val parent: ById)
    }
}

fun Application.hiveModule() {
    routing {
        hives()
        authenticate("keeper") {
            delete<Hives.ById> { hive -> call.respond(HttpStatusCode.NoContent) }
        }
    }
}

private fun Route.hives() {
    get<Hives> { hives -> call.respond(listOf(hives.sort)) }
    get<Hives.New> { call.respond("form") }
    post<Hives> { call.respond(HttpStatusCode.Created) }
    get<Hives.ById> { hive -> call.respond(mapOf("id" to hive.id)) }
    put<Hives.ById.Queen> { queen -> call.respond(mapOf("hive" to queen.parent.id)) }
}
