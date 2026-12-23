package test.railyard

import com.fasterxml.jackson.annotation.JsonProperty

data class Wagon(val id: Long, val name: String, @field:JsonProperty("shed_no") val shed: Int, val parts: List<Part> = emptyList(), val note: String? = null)

data class Part(val kind: String, val kilos: Double)
