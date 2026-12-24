import Vapor

struct TokenMiddleware: AsyncMiddleware {
    func respond(to request: Request, chainingTo next: any AsyncResponder) async throws -> Response {
        guard request.headers.bearerAuthorization?.token == "letmein" else {
            throw Abort(.unauthorized, headers: ["WWW-Authenticate": "Bearer"])
        }
        return try await next.respond(to: request)
    }
}
