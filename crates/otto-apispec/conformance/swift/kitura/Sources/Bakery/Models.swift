import KituraContracts

struct Layer: Codable {
    let flavour: String
    let grams: Double
}

struct Cake: Codable {
    var id: Int
    let name: String
    let vegan: Bool
    let layers: [Layer]
    let note: String?
}

struct CakeFilter: QueryParams {
    let name: String
    let limit: Int?
}
