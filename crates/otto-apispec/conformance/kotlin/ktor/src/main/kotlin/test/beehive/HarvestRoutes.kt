package test.beehive

import io.ktor.http.HttpStatusCode
import io.ktor.http.content.PartData
import io.ktor.http.content.forEachPart
import io.ktor.server.application.ApplicationCall
import io.ktor.server.application.call
import io.ktor.server.request.receive
import io.ktor.server.request.receiveMultipart
import io.ktor.server.request.receiveParameters
import io.ktor.server.response.header
import io.ktor.server.response.respond
import io.ktor.server.routing.Route
import io.ktor.server.routing.get
import io.ktor.server.routing.patch
import io.ktor.server.routing.post
import io.ktor.server.routing.put
import io.ktor.server.routing.route

fun Route.harvestRoutes() {
    route("/harvests") {
        get {
            val from = call.request.queryParameters["from"]
            val limit = call.request.queryParameters["limit"]?.toIntOrNull() ?: 20
            val trace = call.request.headers["X-Trace-Id"]
            val theme = call.request.cookies["theme"]
            call.response.header("X-Seen", listOf(from, limit, trace, theme).joinToString())
            call.respond(listOf(Harvest(1, 120, "mild", listOf("lime"))))
        }
        route("/{harvestId}") {
            get { showHarvest(call) }
            put {
                val draft = call.receive<HarvestDraft>()
                call.respond(Harvest(call.parameters["harvestId"]!!.toLong(), draft.grams))
            }
            patch("note") {
                val form = call.receiveParameters()
                call.respond(HttpStatusCode.Accepted, Failure(form["note"].orEmpty()))
            }
            post("photo") {
                call.receiveMultipart().forEachPart { if (it is PartData.FileItem) it.dispose() }
                call.respond(HttpStatusCode.Created)
            }
        }
    }
}

private suspend fun showHarvest(call: ApplicationCall) {
    val id = call.parameters["harvestId"]?.toLongOrNull()
        ?: return call.respond(HttpStatusCode.BadRequest, Failure("id must be a number"))
    if (id == 0L) call.respond(HttpStatusCode.NotFound, Failure("no such harvest"))
    else call.respond(Harvest(id, 120, "mild", listOf("lime")))
}
