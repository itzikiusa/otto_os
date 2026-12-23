import Foundation
import Hummingbird
import HummingbirdWebSocket

private let prefix = "api"

/// Every route of the application.
func buildRouter() -> Router<AppContext> {
    let router = Router(context: AppContext.self, options: .caseInsensitive)
    router.add(middleware: FileMiddleware("public", urlBasePath: "/assets"))

    router.get("/") { _, _ in "tramway" }
    router.addRoutes(StopController().endpoints, atPath: "\(prefix)/v1/stops")

    let staff = router.group("staff", context: StaffContext.self).add(middleware: LoginMiddleware())
    StaffController().addRoutes(to: staff)

    router.head("probe") { _, _ in HTTPResponse.Status.noContent }
    router.on("probe", method: .options) { _, _ in HTTPResponse.Status.noContent }
    router.on("cache", method: .init("PURGE")!) { _, _ in HTTPResponse.Status.noContent }

    let maps = router.group("maps")
    maps.get("*/legend") { _, _ in "one" }
    maps.get("files/**") { _, context in context.parameters.getCatchAll().joined(separator: "/") }
    maps.get("pictures/{name}.png") { _, context in try context.parameters.require("name") }
    maps.get("line-{number}") { _, context in try context.parameters.require("number", as: Int.self).description }

    router.group("api/v1/tickets").post { request, context in
        try await request.decode(as: Ticket.self, context: context)
    }

    router.get("old") { _, _ in Response.redirect(to: "/", type: .normal) }

    for side in ["east", "west"] {
        router.get("sides/\(side)") { _, _ in HTTPResponse.Status.noContent }
    }
    router.post(RouterPath(ProcessInfo.processInfo.environment["APP_HOOK_PATH"]!)) { _, _ in HTTPResponse.Status.noContent }
    return router
}

public func buildApplication(port: Int) -> some ApplicationProtocol {
    let sockets = Router(context: BasicWebSocketRequestContext.self)
    sockets.ws("live") { inbound, outbound, _ in
        for try await message in inbound.messages(maxSize: 1 << 14) {
            guard case .text(let text) = message else { continue }
            try await outbound.write(.text(text))
        }
    }
    return Application(
        router: buildRouter(),
        server: .http1WebSocketUpgrade(webSocketRouter: sockets),
        configuration: .init(address: .hostname("127.0.0.1", port: port))
    )
}

/// Method and path of every route, one per line.
public func listRoutes() -> String {
    buildRouter().routes.map { "\($0.method.rawValue)\t\($0.path.description)" }.joined(separator: "\n") + "\n"
}
