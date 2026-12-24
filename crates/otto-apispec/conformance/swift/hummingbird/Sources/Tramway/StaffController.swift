import Hummingbird

struct StaffController<Context: RequestContext> {
    func addRoutes(to group: RouterGroup<Context>) {
        group
            .get("rota", use: self.rota)
            .delete("people/{name}", use: self.dismiss)
    }

    @Sendable func rota(_ request: Request, context: Context) async throws -> [Shift] {
        [Shift(driver: "Bo", hours: 8)]
    }

    @Sendable func dismiss(_ request: Request, context: Context) async throws -> HTTPResponse.Status {
        .noContent
    }
}
