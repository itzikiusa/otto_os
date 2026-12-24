package test.camp

import org.springframework.context.annotation.Bean
import org.springframework.context.annotation.Configuration
import org.springframework.http.MediaType
import org.springframework.web.servlet.function.ServerRequest
import org.springframework.web.servlet.function.ServerResponse
import org.springframework.web.servlet.function.body
import org.springframework.web.servlet.function.router

@Configuration
class Routes(private val handler: StaffHandler) {
    @Bean
    fun staffRoutes() = router {
        "/staff".nest {
            GET("", handler::all)
            POST("", handler::hire)
            "/{staffId}".nest {
                GET("/shifts") { req -> ServerResponse.ok().body(mapOf("staff" to req.pathVariable("staffId"))) }
                DELETE("") { ServerResponse.noContent().build() }
            }
        }
        accept(MediaType.TEXT_PLAIN).nest {
            GET("/rules") { ServerResponse.ok().body("no fires") }
        }
        (PUT("/gate") or PATCH("/gate")).invoke { ServerResponse.noContent().build() }
        HEAD("/probe") { ServerResponse.noContent().build() }
        OPTIONS("/probe") { ServerResponse.noContent().build() }
        listOf("north", "south").forEach { side ->
            GET("/gates/$side") { ServerResponse.noContent().build() }
        }
        POST(System.getenv("APP_HOOK_PATH")) { ServerResponse.noContent().build() }
    }
}

data class Worker(val name: String, val hours: Double)

@org.springframework.stereotype.Component
class StaffHandler {
    fun all(request: ServerRequest): ServerResponse {
        val role = request.param("role").orElse("any")
        return ServerResponse.ok().body(listOf(Worker(role, 38.5)))
    }

    fun hire(request: ServerRequest): ServerResponse {
        val worker = request.body<Worker>()
        return ServerResponse.status(201).body(worker)
    }
}
