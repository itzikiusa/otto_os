package test.railyard

import jakarta.annotation.security.RolesAllowed
import jakarta.ws.rs.*
import jakarta.ws.rs.core.MediaType
import jakarta.ws.rs.core.Response
import kotlinx.coroutines.delay
import org.jboss.resteasy.reactive.ResponseStatus
import org.jboss.resteasy.reactive.RestForm
import org.jboss.resteasy.reactive.RestHeader
import org.jboss.resteasy.reactive.RestPath
import org.jboss.resteasy.reactive.RestQuery
import org.jboss.resteasy.reactive.multipart.FileUpload

private const val ROOT = "wagons"

@Path("/$ROOT")
@Produces(MediaType.APPLICATION_JSON)
class WagonResource {
    @GET
    fun list(@RestQuery @DefaultValue("1") page: Int, @RestQuery kind: String?, @RestHeader("X-Trace-Id") trace: String?): List<Wagon> =
        listOf(sample(page.toLong(), "$kind$trace"))

    @GET
    @Path("/{id}")
    suspend fun show(@RestPath id: Long): Wagon {
        delay(1)
        if (id == 0L) throw NotFoundException()
        return sample(id, "coal")
    }

    @POST
    @ResponseStatus(201)
    @RolesAllowed("boss")
    fun add(wagon: Wagon): Wagon = wagon

    @PUT
    @Path("{id: \\d+}")
    fun replace(id: Long, wagon: Wagon) = wagon

    @PATCH
    @Path("{id}/name")
    @Consumes(MediaType.APPLICATION_FORM_URLENCODED)
    fun rename(id: Long, @RestForm name: String): Map<String, String> = mapOf("name" to name)

    @DELETE
    @Path("{id}")
    @RolesAllowed("boss")
    fun scrap(id: Long): Response = Response.noContent().build()

    @POST
    @Path("{id}/photo")
    @Consumes(MediaType.MULTIPART_FORM_DATA)
    fun photo(id: Long, @RestForm photo: FileUpload): Map<String, Long> = mapOf("size" to photo.size())

    @Path("{id}/axles")
    fun axles(id: Long) = AxleResource()

    private fun sample(id: Long, name: String) = Wagon(id, name, 2, listOf(Part("wheel", 80.5)), "old")
}

/** A sub-resource: its paths continue those of the locator. */
class AxleResource {
    @GET
    @Path("/{no}")
    @Produces(MediaType.TEXT_PLAIN)
    fun axle(@RestPath no: Int): String = "axle $no"
}
