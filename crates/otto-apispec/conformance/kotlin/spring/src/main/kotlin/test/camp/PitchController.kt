package test.camp

import jakarta.validation.Valid
import org.springframework.http.HttpStatus
import org.springframework.http.MediaType
import org.springframework.http.ResponseEntity
import org.springframework.web.bind.annotation.*
import org.springframework.web.multipart.MultipartFile

@RestController
@RequestMapping("/\${camp.version}$PITCHES")
class PitchController {
    @GetMapping
    fun list(
        @RequestParam(defaultValue = "1") page: Int,
        @RequestParam season: Season?,
        @RequestHeader("X-Trace-Id", required = false) trace: String?,
    ): List<Pitch> = listOf(sample(page.toLong()))

    @GetMapping("/{id}")
    fun show(@PathVariable id: Long): ResponseEntity<Pitch> =
        if (id == 0L) ResponseEntity.notFound().build() else ResponseEntity.ok(sample(id))

    @PostMapping
    @ResponseStatus(HttpStatus.CREATED)
    fun create(@Valid @RequestBody pitch: Pitch) = pitch

    @PutMapping("/{id}")
    fun replace(@PathVariable id: Long, @RequestBody pitch: Pitch): Pitch = pitch

    @PatchMapping("/{id}/name", consumes = [MediaType.APPLICATION_FORM_URLENCODED_VALUE])
    fun rename(@PathVariable id: Long, @RequestParam name: String): Map<String, String> = mapOf("name" to name)

    @DeleteMapping("/{id}")
    @ResponseStatus(HttpStatus.NO_CONTENT)
    fun remove(@PathVariable id: Long) = Unit

    @PostMapping("/{id}/photo", consumes = [MediaType.MULTIPART_FORM_DATA_VALUE])
    fun photo(@PathVariable id: Long, @RequestPart photo: MultipartFile): Map<String, Long> = mapOf("size" to photo.size)

    companion object {
        fun sample(id: Long) = Pitch(id, "lake", 4, guests = listOf(Guest("Ann")))
    }
}

/** The mappings of the interface hold for the class. */
interface Bookable {
    @GetMapping("/free/{day}")
    fun free(@PathVariable day: String): Boolean
}

@RestController
class BookingController : Bookable {
    override fun free(day: String) = true

    @RequestMapping("/ping", "/health", method = [RequestMethod.GET, RequestMethod.POST])
    fun ping() = "pong"

    @RequestMapping(value = ["/anything/{*rest}"])
    fun anything(@PathVariable rest: String) = rest
}
