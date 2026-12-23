import Vapor

struct ShipsController: RouteCollection {
    func boot(routes: any RoutesBuilder) throws {
        let ships = routes.grouped("ships")
        ships.get(use: index)
        ships.get(":shipID", use: self.show)

        let locked = ships.grouped(TokenMiddleware())
        locked.post(use: create)
        locked.on(.POST, ":shipID", "photo", body: .stream, use: upload)
        locked.group(":shipID") { ship in
            ship.put(use: replace)
            ship.patch("name", use: rename)
            ship.delete(use: remove)
        }
    }

    @Sendable func index(req: Request) async throws -> [Ship] {
        let query = try req.query.decode(ShipQuery.self)
        let trace = req.headers.first(name: "X-Trace-Id")
        req.logger.debug("page \(query.page ?? 1) trace \(trace ?? "") theme \(req.cookies["theme"]?.string ?? "")")
        return [Ship(id: UUID(), name: trace ?? "Freya", kind: query.kind ?? .car, decks: [Deck(level: query.page ?? 1, seats: 80)], builtOn: Date())]
    }

    @Sendable func show(req: Request) async throws -> Ship {
        guard req.parameters.get("shipID") != "0" else { throw Abort(.notFound, reason: "no such ship") }
        return Ship(id: UUID(), name: "Freya", kind: .foot, decks: [Deck(level: 1, seats: 80)], builtOn: nil)
    }

    @Sendable func create(req: Request) async throws -> Ship {
        try req.content.decode(Ship.self)
    }

    @Sendable func replace(req: Request) async throws -> Ship {
        try req.content.decode(Ship.self)
    }

    @Sendable func rename(req: Request) async throws -> HTTPStatus {
        let name: String = try req.content.get(at: "name")
        return name.isEmpty ? .badRequest : .accepted
    }

    @Sendable func remove(req: Request) async throws -> HTTPStatus { .noContent }

    @Sendable func upload(req: Request) async throws -> HTTPStatus {
        let limit: Int? = req.query["limit"]
        return limit == 0 ? .badRequest : .created
    }
}
