import PerfectHTTP

struct Chapter: Codable {
    let title: String
    let pages: Int
}

struct Book: Codable {
    let id: String
    let name: String
    let price: Double
    let chapters: [Chapter]
}

struct Session {
    let user: String
}

/// The typed routes: the first handler prepares the value the next ones receive.
func bookRoutes() -> Routes {
    var books = TRoutes(baseUri: "/api/v1/books", handler: open)
    books.add(TRoute(method: .get, uri: "/shelf/all", handler: list))
    books.add(TRoute(method: .get, uri: "/{id}", handler: show))
    books.add(TRoute(methods: [.put, .patch], uri: "/{id}/lend") { (session: Session) throws -> HTTPResponseNoContent in
        HTTPResponseNoContent(status: .noContent)
    })
    var routes = Routes()
    routes.add(books)
    routes.add(TRoute(method: .post, uri: "/api/v1/intake", handler: take))
    return routes
}

private func open(request: HTTPRequest) throws -> Session {
    Session(user: request.header(.userAgent) ?? "nobody")
}

private func list(session: Session) throws -> [Book] {
    [sample("1")]
}

private func show(session: Session) throws -> Book {
    sample(session.user.isEmpty ? "2" : "1")
}

private func take(request: HTTPRequest) throws -> Book {
    let book: Book = try request.decode()
    return book
}

private func sample(_ id: String) -> Book {
    Book(id: id, name: "Atlas", price: 12.5, chapters: [Chapter(title: "Maps", pages: 12)])
}
