package test.garden

import com.fasterxml.jackson.annotation.JsonProperty
import io.micronaut.serde.annotation.Serdeable

@Serdeable
data class Bed(
    val id: Long,
    val name: String,
    @param:JsonProperty("bed_no") @get:JsonProperty("bed_no") val number: Int,
    val note: String? = null,
    val plants: List<Plant> = emptyList(),
)

@Serdeable
data class Plant(val kind: String, val metres: Double)
