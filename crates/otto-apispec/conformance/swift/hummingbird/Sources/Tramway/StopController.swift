import Foundation
import Hummingbird

struct StopController {
    var endpoints: RouteCollection<AppContext> {
        RouteCollection(context: AppContext.self)
            .get(use: self.list)
            .post(use: self.create)
            .get(":id", use: self.show)
            .put(":id", use: self.replace)
            .delete(":id", use: self.remove)
            .patch("{id}/name") { request, context in
                let body = try await request.decode(as: StopName.self, context: context)
                return body.name
            }
    }

    @Sendable func list(request: Request, context: AppContext) async throws -> [Stop] {
        let page = request.uri.queryParameters.get("page", as: Int.self) ?? 1
        var name = request.uri.queryParameters.get("name") ?? "Main"
        if let trace = request.headers[.init("X-Trace-Id")!] {
            name += trace
        }
        return [self.sample(page, name)]
    }

    @Sendable func create(request: Request, context: AppContext) async throws -> EditedResponse<Stop> {
        let stop = try await request.decode(as: Stop.self, context: context)
        return EditedResponse(status: .created, response: stop)
    }

    @Sendable func show(request: Request, context: AppContext) async throws -> Stop {
        let id = try context.parameters.require("id", as: Int.self)
        guard id != 0 else { throw HTTPError(.notFound, message: "no such stop") }
        return self.sample(id, "Main")
    }

    @Sendable func replace(request: Request, context: AppContext) async throws -> Stop {
        var stop = try await request.decode(as: Stop.self, context: context)
        stop.id = try context.parameters.require("id", as: Int.self)
        return stop
    }

    @Sendable func remove(request: Request, context: AppContext) async throws -> HTTPResponse.Status {
        .noContent
    }

    private func sample(_ id: Int, _ name: String) -> Stop {
        Stop(id: id, name: name, kind: .street, platforms: [.init(letter: "A", metres: 32.5)], openedOn: Date(timeIntervalSince1970: 0))
    }
}
