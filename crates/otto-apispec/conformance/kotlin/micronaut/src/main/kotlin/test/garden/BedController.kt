package test.garden

import io.micronaut.http.HttpResponse
import io.micronaut.http.HttpStatus
import io.micronaut.http.MediaType
import io.micronaut.http.annotation.*
import io.micronaut.http.multipart.CompletedFileUpload
import io.micronaut.security.annotation.Secured
import io.micronaut.security.rules.SecurityRule
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.flowOf

const val BEDS = "/api/beds"

@Controller(BEDS)
@Secured(SecurityRule.IS_ANONYMOUS)
class BedController(private val beds: Beds) {
    @Get
    fun index(@QueryValue(defaultValue = "1") page: Int, @QueryValue kind: String?, @Header("X-Trace-Id") trace: String?): List<Bed> =
        listOf(beds.sample(page.toLong(), "$kind$trace"))

    @Get("/{id}")
    suspend fun show(id: Long): HttpResponse<Bed> = if (id == 0L) HttpResponse.notFound() else HttpResponse.ok(beds.sample(id, "herbs"))

    @Get("/all")
    fun all(): Flow<Bed> = flowOf(beds.sample(1, "herbs"))

    @Post
    @Status(HttpStatus.CREATED)
    @Secured(SecurityRule.IS_AUTHENTICATED)
    suspend fun save(@Body bed: Bed) = bed

    @Put("/{id}")
    fun replace(@PathVariable id: Long, @Body bed: Bed): Bed = bed

    @Patch("/{id}/name{?loud}")
    fun rename(id: Long, name: String, @QueryValue loud: Boolean?): Map<String, String> = mapOf("name" to if (loud == true) name.uppercase() else name)

    @Delete("/{id}")
    @Secured(SecurityRule.IS_AUTHENTICATED)
    fun remove(id: Long): HttpResponse<Unit> = HttpResponse.noContent()

    @Post("/{id}/photo", consumes = [MediaType.MULTIPART_FORM_DATA], produces = [MediaType.TEXT_PLAIN])
    fun photo(id: Long, photo: CompletedFileUpload): String = photo.filename
}

@jakarta.inject.Singleton
class Beds {
    fun sample(id: Long, name: String) = Bed(id, name, 3, "sunny", listOf(Plant("mint", 0.5)))
}
