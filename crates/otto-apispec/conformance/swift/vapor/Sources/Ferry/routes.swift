import Vapor

enum Paths {
    static let api: PathComponent = "api"
    static let health = "healthz"
}

func routes(_ app: Application) throws {
    app.get { _ in "ferries" }
    app.get(PathComponent(stringLiteral: Paths.health)) { _ in HTTPStatus.ok }
    app.on(.HEAD, "probe") { _ in HTTPStatus.noContent }
    app.on(.OPTIONS, "probe") { _ in HTTPStatus.noContent }
    app.on(.PURGE, "cache", body: .collect(maxSize: "1mb")) { _ in HTTPStatus.noContent }

    // Parameters, one anonymous segment, and the rest of the path.
    app.get("lines", ":line", "stops", ":stop") { req -> Stop in
        guard let stop = req.parameters.get("stop", as: Int.self) else { throw Abort(.badRequest) }
        return Stop(id: stop, name: try req.parameters.require("line"))
    }
    app.get("maps", "*", "legend") { _ in "legend" }
    app.get("files", "**") { req in req.parameters.getCatchall().joined(separator: "/") }
    app.get("old") { req in req.redirect(to: "/", redirectType: .permanent) }
    app.webSocket("live") { _, ws in ws.send("hello") }

    let v1 = app.grouped(Paths.api, "v1")
    try v1.register(collection: ShipsController())
    try v1.grouped("crew").register(collection: CrewController(prefix: "members"))

    v1.group("tickets") { tickets in
        tickets.post(use: sellTicket)
        tickets.group(":ticketID") { one in
            one.get { req in try req.parameters.require("ticketID") }
            one.group(TokenMiddleware()) { locked in
                locked.delete { _ in HTTPStatus.noContent }
            }
        }
    }

    for season in ["summer", "winter"] {
        app.get("timetable", .constant(season)) { _ in season }
    }

    let feed = Environment.get("FEED_PATH") ?? "feed.xml"
    app.get(feed.pathComponents) { _ in "<x/>" }
    app.post(Environment.get("APP_HOOK_PATH")!.pathComponents) { _ in HTTPStatus.noContent }
}

@Sendable func sellTicket(_ req: Request) async throws -> Response {
    try TicketOrder.validate(content: req)
    let order = try req.content.decode(TicketOrder.self)
    return try await Ticket(id: UUID(), passenger: order.passenger).encodeResponse(status: .created, for: req)
}
