import Vapor

final class CrewController: RouteCollection {
    let prefix: PathComponent

    init(prefix: PathComponent) { self.prefix = prefix }

    func boot(routes: any RoutesBuilder) throws {
        routes.group(prefix) { crew in
            crew.get(use: all)
            crew.get("search", use: search)
        }
        routes.post("photos") { req -> HTTPStatus in
            _ = try req.content.decode(PhotoUpload.self)
            return .created
        }
    }

    @Sendable func all(req: Request) -> [String] { ["Ada"] }

    @Sendable func search(req: Request) throws -> [String: String] {
        let term = try req.query.get(String.self, at: "q")
        return ["q": term]
    }
}
