import Hummingbird
import HummingbirdRouter

struct Part: Codable {
    let colour: String
    let grams: Double
}

struct Toy: ResponseCodable {
    var id: Int
    let name: String
    let shelf_no: Int
    let parts: [Part]
}

/// The routes of the toys, as a controller of the result builder.
struct ToyController<Context: RouterRequestContext>: RouterController {
    var body: some RouterMiddleware<Context> {
        RouteGroup("toys") {
            Get(handler: self.list)
            Post(handler: self.create)
            Get(":id", handler: self.show)
            Put("{id}", handler: self.replace)
            Delete(":id") { _, _ in HTTPResponse.Status.noContent }
            Patch(":id/name") { request, _ in
                try await request.body.collect(upTo: 1024)
            }
        }
    }

    @Sendable func list(request: Request, context: Context) async throws -> [Toy] {
        let page = request.uri.queryParameters.get("page", as: Int.self) ?? 1
        let name = request.uri.queryParameters.get("name") ?? "Bear"
        return [self.sample(page, name + (request.headers[.init("X-Trace-Id")!] ?? ""))]
    }

    @Sendable func create(request: Request, context: Context) async throws -> EditedResponse<Toy> {
        try await EditedResponse(status: .created, response: request.decode(as: Toy.self, context: context))
    }

    @Sendable func show(request: Request, context: Context) async throws -> Toy {
        let id = try context.parameters.require("id", as: Int.self)
        if id == 0 { throw HTTPError(.notFound, message: "no such toy") }
        return self.sample(id, "Bear")
    }

    @Sendable func replace(request: Request, context: Context) async throws -> Toy {
        var toy = try await request.decode(as: Toy.self, context: context)
        toy.id = try context.parameters.require("id", as: Int.self)
        return toy
    }

    private func sample(_ id: Int, _ name: String) -> Toy {
        Toy(id: id, name: name, shelf_no: 2, parts: [.init(colour: "red", grams: 2.5)])
    }
}
