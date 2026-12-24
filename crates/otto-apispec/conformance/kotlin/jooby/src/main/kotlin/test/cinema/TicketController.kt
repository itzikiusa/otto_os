package test.cinema

import io.jooby.annotation.DELETE
import io.jooby.annotation.GET
import io.jooby.annotation.POST
import io.jooby.annotation.Path
import io.jooby.annotation.PathParam
import io.jooby.annotation.QueryParam

data class Ticket(val seat: String, val price: Double)

@Path("/tickets")
class TicketController {
    @GET
    fun all(@QueryParam limit: Int?): List<Ticket> = listOf(Ticket("a${limit ?: 1}", 9.5))

    @POST
    fun sell(ticket: Ticket): Ticket = ticket

    @GET("/{seat}")
    fun one(@PathParam seat: String): Ticket = Ticket(seat, 9.5)

    @DELETE
    @Path("/{seat}")
    fun refund(@PathParam seat: String): Boolean = true
}
