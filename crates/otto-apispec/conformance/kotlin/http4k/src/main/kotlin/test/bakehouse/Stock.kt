package test.bakehouse

import org.http4k.contract.ContractRoute
import org.http4k.contract.bindContract
import org.http4k.contract.contract
import org.http4k.contract.div
import org.http4k.contract.meta
import org.http4k.contract.openapi.ApiInfo
import org.http4k.contract.openapi.v3.OpenApi3
import org.http4k.core.Body
import org.http4k.core.HttpHandler
import org.http4k.core.Method.GET
import org.http4k.core.Method.POST
import org.http4k.core.Response
import org.http4k.core.Status.Companion.CREATED
import org.http4k.core.Status.Companion.OK
import org.http4k.core.with
import org.http4k.format.Jackson
import org.http4k.format.Jackson.auto
import org.http4k.lens.Path
import org.http4k.lens.Query
import org.http4k.lens.int
import org.http4k.lens.string

data class Sack(val flour: String, val kilos: Double)

private val sack = Body.auto<Sack>().toLens()
private val limit = Query.int().optional("limit", "How many")

/** Routes that describe themselves. */
fun stockContract() = contract {
    renderer = OpenApi3(ApiInfo("Stock", "1"), Jackson)
    descriptionPath = "/openapi.json"
    routes += "/sacks" / Path.string().of("flour") meta {
        summary = "One sack"
        operationId = "sack"
        queries += limit
        returning(OK, sack to Sack("rye", 25.0))
    } bindContract GET to { flour -> { request -> Response(OK).with(sack of Sack(flour, (limit(request) ?: 1).toDouble())) } }
    routes += addSack()
}

private fun addSack(): ContractRoute {
    val handler: HttpHandler = { request -> Response(CREATED).with(sack of sack(request)) }
    return "/sacks" meta {
        summary = "Adds a sack"
        receiving(sack to Sack("rye", 25.0))
        returning(CREATED, sack to Sack("rye", 25.0))
    } bindContract POST to handler
}
