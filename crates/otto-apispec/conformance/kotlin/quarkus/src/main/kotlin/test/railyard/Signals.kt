package test.railyard

import jakarta.ws.rs.GET
import jakarta.ws.rs.HEAD
import jakarta.ws.rs.OPTIONS
import jakarta.ws.rs.Path
import jakarta.ws.rs.PathParam
import jakarta.ws.rs.Produces
import jakarta.ws.rs.core.Response

/** The mappings of the interface hold for the class. */
@Path("signals")
interface Signals {
    @GET
    @Path("{track}/{rest: .+}")
    @Produces("text/plain")
    fun signal(@PathParam("track") track: String, @PathParam("rest") rest: String): String
}

class SignalResource : Signals {
    override fun signal(track: String, rest: String) = track + rest
}

@Path("")
class RootResource {
    @GET
    @Produces("text/plain")
    fun home() = "railyard"

    @HEAD
    @Path("probe")
    fun probe(): Response = Response.noContent().build()

    @OPTIONS
    @Path("probe")
    fun options(): Response = Response.noContent().build()
}
