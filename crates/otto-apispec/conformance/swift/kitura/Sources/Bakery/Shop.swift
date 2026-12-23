import Foundation
import Kitura

struct Login: RouterMiddleware {
    func handle(request: RouterRequest, response: RouterResponse, next: @escaping () -> Void) throws {
        guard request.headers["Authorization"] == "Bearer letmein" else {
            try response.send(status: .unauthorized).end()
            return
        }
        next()
    }
}

private func done(_ request: RouterRequest, _ response: RouterResponse, _ next: @escaping () -> Void) {
    response.status(.noContent)
    next()
}

public func buildRouter() -> Router {
    let router = Router()
    CakeRoutes().register(on: router)

    router.get("/") { _, response, next in
        response.send("bakery")
        next()
    }

    // A router below another one.
    let orders = router.route("/api/v1/orders")
    orders.get("/:order") { request, response, next in
        response.send(json: ["order": request.parameters["order"] ?? ""])
        next()
    }
    orders.get("/:order/lines/:line(\\d+)", handler: done)
    orders.route("/archive").get("/:year", handler: done)

    let staff = router.route("/staff")
    staff.all(middleware: Login())
    staff.get("/rota") { _, response, next in
        response.send(json: ["driver": "Bo", "hours": 8] as [String: Any])
        next()
    }
    staff.delete("/people/:name", handler: done)

    router.get("/menus/:language?", handler: done)
    router.get("/files/*") { request, response, next in
        response.send(request.matchedPath)
        next()
    }
    router.head("/probe", handler: done)
    router.options("/probe", handler: done)
    router.all("/any", handler: done)

    // The body parser fills request.body for the routes registered after it.
    router.post("/forms", middleware: BodyParser())
    router.post("/forms") { request, response, next in
        guard let fields = request.body?.asURLEncoded, let name = fields["name"] else {
            response.status(.badRequest)
            return next()
        }
        response.send(json: ["name": name])
        next()
    }

    router.all("/assets", middleware: StaticFileServer(path: "./public"))

    // One path, several methods.
    router.route("/oven").get(handler: done).put(handler: done)

    for side in ["east", "west"] {
        router.get("/sides/\(side)", handler: done)
    }
    router.post(ProcessInfo.processInfo.environment["APP_HOOK_PATH"], handler: done)
    return router
}
