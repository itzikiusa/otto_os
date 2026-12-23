import Hummingbird

struct AppContext: RequestContext {
    var coreContext: CoreRequestContextStorage

    init(source: Source) {
        self.coreContext = .init(source: source)
    }
}

/// The context of the routes behind the login.
struct StaffContext: ChildRequestContext {
    var coreContext: CoreRequestContextStorage

    init(context: AppContext) throws {
        self.coreContext = context.coreContext
    }
}

struct LoginMiddleware<Context: RequestContext>: RouterMiddleware {
    func handle(_ request: Request, context: Context, next: (Request, Context) async throws -> Response) async throws -> Response {
        guard request.headers[.authorization] == "Bearer letmein" else { throw HTTPError(.unauthorized) }
        return try await next(request, context)
    }
}
