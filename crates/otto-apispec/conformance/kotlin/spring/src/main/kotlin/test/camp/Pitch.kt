package test.camp

import com.fasterxml.jackson.annotation.JsonProperty
import jakarta.validation.constraints.Min

data class Pitch(
    val id: Long,
    val name: String,
    @get:Min(0) @JsonProperty("tent_no") val tent: Int,
    val note: String? = null,
    val guests: List<Guest> = emptyList(),
)

data class Guest(val name: String, val child: Boolean = false)

enum class Season { SUMMER, WINTER }
