package test.clinic

import io.javalin.Javalin
import io.javalin.apibuilder.ApiBuilder.delete
import io.javalin.apibuilder.ApiBuilder.get
import io.javalin.apibuilder.ApiBuilder.patch
import io.javalin.apibuilder.ApiBuilder.path
import io.javalin.apibuilder.ApiBuilder.post
import io.javalin.apibuilder.ApiBuilder.put
import io.javalin.config.RoutesConfig
import io.javalin.http.UnauthorizedResponse
import io.javalin.http.staticfiles.Location
import io.javalin.security.RouteRole

enum class Role : RouteRole { ANYONE, NURSE }

private const val API = "/api"

fun main() {
    clinic().start(7070)
}

fun clinic(): Javalin = Javalin.create { config ->
    config.startup.showJavalinBanner = false
    config.staticFiles.add { files ->
        files.hostedPath = "/assets"
        files.directory = "/public"
        files.location = Location.CLASSPATH
    }
    config.routes.beforeMatched { ctx ->
        if (Role.NURSE in ctx.routeRoles() && ctx.header("Authorization") != "Bearer letmein") {
            ctx.header("WWW-Authenticate", "Bearer")
            throw UnauthorizedResponse()
        }
    }
    config.routes.apiBuilder {
        path(API) {
            path("patients") {
                get(Patients::list)
                post(Patients::admit)
                path("{patientId}") {
                    get(Patients::show)
                    put(Patients::replace, Role.NURSE)
                    delete({ ctx -> ctx.status(204) }, Role.NURSE)
                    patch("bed", Patients::move)
                    post("scan", Patients::scan)
                }
            }
            get("wards/{ward}/rooms/{room}") { it.json(mapOf("ward" to it.pathParam("ward"), "room" to it.pathParam("room").toInt())) }
        }
    }
    config.routes.plain()
}

/** An extension function that adds more routes. */
private fun RoutesConfig.plain() {
    get("/") { ctx -> ctx.result("clinic") }
    get("/files/<path>") { ctx -> ctx.result(ctx.pathParam("path")) }
    get("/open/*") { it.result("open") }
    head("/probe") { it.status(204) }
    options("/probe") { it.status(204) }
    get("/rota", { ctx -> ctx.json(listOf("Ann")) }, Role.NURSE)
    listOf("day", "night").forEach { shift -> get("/shifts/$shift") { it.result(shift) } }
    post(System.getenv("APP_HOOK_PATH")) { it.status(204) }
}
