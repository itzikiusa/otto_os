package test.clinic

import com.fasterxml.jackson.annotation.JsonProperty
import io.javalin.http.Context
import io.javalin.http.HttpStatus
import io.javalin.http.NotFoundResponse
import io.javalin.http.bodyAsClass
import io.javalin.http.bodyValidator
import io.javalin.http.pathParamAsClass
import io.javalin.http.queryParamAsClass

data class Patient(val id: Long, val name: String, @JsonProperty("bed_no") val bed: Int, val visits: List<Visit> = emptyList(), val note: String? = null)

data class Visit(val reason: String, val hours: Double)

object Patients {
    fun list(ctx: Context) {
        val ward = ctx.queryParam("ward") ?: "any"
        val page = ctx.queryParamAsClass<Int>("page").getOrDefault(1)
        ctx.header("X-Seen", ctx.header("X-Trace-Id") + ctx.cookie("theme"))
        ctx.json(listOf(sample(page.toLong(), ward)))
    }

    fun admit(ctx: Context) {
        val patient = ctx.bodyAsClass<Patient>()
        ctx.status(HttpStatus.CREATED).json(patient)
    }

    fun show(ctx: Context) {
        val id = ctx.pathParamAsClass<Long>("patientId").get()
        if (id == 0L) throw NotFoundResponse()
        ctx.json(sample(id, "Ann"))
    }

    fun replace(ctx: Context) {
        ctx.json(ctx.bodyValidator<Patient>().check({ it!!.bed > 0 }, "bed").get())
    }

    fun move(ctx: Context) {
        val bed = ctx.formParam("bed")?.toInt() ?: 0
        ctx.json(mapOf("bed" to bed))
    }

    fun scan(ctx: Context) {
        val file = ctx.uploadedFile("scan")
        ctx.status(201).result(file?.filename() ?: "")
    }

    private fun sample(id: Long, name: String) = Patient(id, name, 4, listOf(Visit("cough", 1.5)), "calm")
}
