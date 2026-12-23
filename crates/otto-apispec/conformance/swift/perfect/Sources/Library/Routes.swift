import Foundation
import PerfectHTTP
import PerfectHTTPServer

private func done(request: HTTPRequest, response: HTTPResponse) {
    response.completed(status: .noContent)
}

private func login(request: HTTPRequest, response: HTTPResponse) {
    guard request.header(.authorization) == "Bearer letmein" else {
        response.completed(status: .unauthorized)
        return
    }
    response.next()
}

public func allRoutes() -> Routes {
    var routes = Routes()
    routes.add(method: .get, uri: "/") { _, response in
        response.setHeader(.contentType, value: "text/plain")
        response.appendBody(string: "library")
        response.completed()
    }
    routes.add(bookRoutes())

    routes.add(Route(method: .get, uri: "/search") { request, response in
        guard let term = request.param(name: "q") else {
            response.completed(status: .badRequest)
            return
        }
        let page = Int(request.param(name: "page", defaultValue: "1") ?? "1") ?? 1
        try? response.setBody(json: ["q": term, "page": page] as [String: Any])
        response.completed()
    })
    routes.add(method: .post, uris: ["/loans", "/v2/loans"], handler: done)
    routes.add([
        Route(method: .delete, uri: "/loans/{loan}", handler: done),
        Route(methods: [.put, .patch], uri: "/loans/{loan}", handler: done),
    ])
    routes.add(uri: "/any", handler: done)
    routes.add(method: .get, uri: "/rooms/*/key", handler: done)
    routes.add(method: .get, uri: "/files/**") { request, response in
        response.appendBody(string: request.urlVariables[routeTrailingWildcardKey] ?? "")
        response.completed()
    }

    var staff = Routes(baseUri: "/staff", handler: login)
    staff.add(method: .get, uri: "/rota", handler: done)
    var people = Routes(baseUri: "/people")
    people.add(method: .delete, uri: "/{name}", handler: done)
    staff.add(people)
    routes.add(staff)

    routes.add(method: .get, uri: "/assets/**", handler: StaticFileHandler(documentRoot: "./public", allowResponseFilters: true).handleRequest)

    for side in ["east", "west"] {
        routes.add(method: .get, uri: "/sides/\(side)", handler: done)
    }
    routes.add(method: .post, uri: ProcessInfo.processInfo.environment["APP_HOOK_PATH"]!, handler: done)
    return routes
}

public func serve(_ routes: Routes, port: Int) throws {
    let server = HTTPServer()
    server.serverAddress = "127.0.0.1"
    server.serverPort = UInt16(port)
    server.serverName = "localhost"
    server.addRoutes(routes)
    try server.start()
}
