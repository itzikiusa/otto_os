package test.garden

import io.micronaut.http.HttpResponse
import io.micronaut.http.MediaType
import io.micronaut.http.annotation.Controller
import io.micronaut.http.annotation.Get
import io.micronaut.http.annotation.Head
import io.micronaut.http.annotation.Options
import io.micronaut.http.annotation.Post
import io.micronaut.http.annotation.Produces
import io.micronaut.security.annotation.Secured

/** The mappings of the interface hold for the controller. */
interface Weather {
    @Get("/rain/{month}")
    @Produces(MediaType.TEXT_PLAIN)
    fun rain(month: String): String
}

@Controller("/weather")
@Secured("isAnonymous()")
open class WeatherController : Weather {
    override fun rain(month: String) = month

    @Get(uris = ["/", "/today"], produces = [MediaType.TEXT_PLAIN])
    fun today() = "sunny"

    @Get("/archive/{+file}", produces = [MediaType.TEXT_PLAIN])
    fun archive(file: String) = file

    @Get("/days/{year}{/month}", produces = [MediaType.TEXT_PLAIN])
    fun days(year: Int, month: Int?) = "$year$month"

    @Head("/probe")
    fun probe(): HttpResponse<Unit> = HttpResponse.noContent()

    @Options("/probe")
    fun options(): HttpResponse<Unit> = HttpResponse.noContent()

    @Post("\${APP_HOOK_PATH}")
    fun hook(): HttpResponse<Unit> = HttpResponse.noContent()
}
