import Foundation
import Hummingbird
import HummingbirdRouter

struct LoginMiddleware<Context: RequestContext>: RouterMiddleware {
    func handle(_ request: Request, context: Context, next: (Request, Context) async throws -> Response) async throws -> Response {
        guard request.headers[.authorization] == "Bearer letmein" else { throw HTTPError(.unauthorized) }
        return try await next(request, context)
    }
}

@Sendable private func done(_ request: Request, _ context: BasicRouterRequestContext) -> HTTPResponse.Status { .noContent }

public func buildApplication(port: Int) -> some ApplicationProtocol {
    let hook = RouterPath(ProcessInfo.processInfo.environment["APP_HOOK_PATH"]!)
    let router = RouterBuilder(context: BasicRouterRequestContext.self) {
        Get { _, _ in "toyshop" }
        RouteGroup("/api/v1") {
            ToyController()
            RouteGroup("orders/{order}") {
                Get("lines/{line}") { _, context in
                    try context.parameters.require("order") + "/" + context.parameters.require("line")
                }
                Route(.options, "lines", handler: done)
            }
        }
        RouteGroup("staff") {
            LoginMiddleware()
            Get("rota") { _, _ in ["Bo"].joined() }
            Delete("people/{name}", handler: done)
        }
        // A login for one route only.
        Get("safe") {
            LoginMiddleware()
            Handle { _, _ in "coins" }
        }
        Head("probe", handler: done)
        Route(.init("PURGE")!, "cache", handler: done)
        Get("files/**") { _, context in context.parameters.getCatchAll().joined(separator: "/") }
        Post(hook, handler: done)
    }
    return Application(responder: router, configuration: .init(address: .hostname("127.0.0.1", port: port)))
}
