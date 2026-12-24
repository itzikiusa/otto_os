import Vapor

struct Stop: Content {
    var id: Int
    var name: String
}

struct Ship: Content {
    enum Kind: String, Codable { case car, foot }

    var id: UUID?
    var name: String
    var kind: Kind
    var decks: [Deck]
    var builtOn: Date?

    enum CodingKeys: String, CodingKey {
        case id, name, kind, decks
        case builtOn = "built_on"
    }
}

struct Deck: Codable {
    var level: Int
    var seats: Int = 0
}

struct ShipQuery: Content {
    var kind: Ship.Kind?
    var page: Int?
}

struct TicketOrder: Content, Validatable {
    var passenger: String
    var seats: Int?

    static func validations(_ validations: inout Validations) {
        validations.add("passenger", as: String.self, is: !.empty)
    }
}

struct Ticket: Content {
    var id: UUID
    var passenger: String
}

struct PhotoUpload: Content {
    var photo: File
    var caption: String?
}
