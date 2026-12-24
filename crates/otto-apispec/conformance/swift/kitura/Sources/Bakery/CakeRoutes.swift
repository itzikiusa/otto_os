import Kitura
import KituraContracts

/// The typed routes: Kitura reads and writes the JSON itself.
struct CakeRoutes {
    func register(on router: Router) {
        router.get("/cakes", handler: list)
        router.get("/cakes", handler: show)
        router.post("/cakes", handler: bake)
        router.put("/cakes", handler: replace)
        router.patch("/cakes", handler: replace)
        router.delete("/cakes", handler: remove)
        router.get("/search") { (filter: CakeFilter, respond: ([Cake]?, RequestError?) -> Void) in
            respond([sample(id: filter.limit ?? 1, name: filter.name)], nil)
        }
    }

    private func list(respond: ([Cake]?, RequestError?) -> Void) {
        respond([sample(id: 1, name: "Opera")], nil)
    }

    private func show(id: Int, respond: (Cake?, RequestError?) -> Void) {
        id == 0 ? respond(nil, .notFound) : respond(sample(id: id, name: "Opera"), nil)
    }

    private func bake(cake: Cake, respond: (Cake?, RequestError?) -> Void) {
        respond(cake, nil)
    }

    private func replace(id: Int, cake: Cake, respond: (Cake?, RequestError?) -> Void) {
        var saved = cake
        saved.id = id
        respond(saved, nil)
    }

    private func remove(id: Int, respond: (RequestError?) -> Void) {
        respond(nil)
    }
}

private func sample(id: Int, name: String) -> Cake {
    Cake(id: id, name: name, vegan: true, layers: [Layer(flavour: "coffee", grams: 80.5)], note: nil)
}
