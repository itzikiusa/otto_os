import Foundation
import Hummingbird

enum StopKind: String, Codable {
    case street
    case depot
}

struct Platform: Codable {
    let letter: String
    let metres: Double
}

struct Stop: ResponseCodable {
    var id: Int
    var name: String
    var kind: StopKind
    var platforms: [Platform]
    var openedOn: Date?

    enum CodingKeys: String, CodingKey {
        case id, name, kind, platforms
        case openedOn = "opened_on"
    }
}

struct StopName: Decodable {
    let name: String
}

struct Shift: ResponseEncodable {
    let driver: String
    let hours: Int
}

struct Ticket: ResponseEncodable, Decodable {
    let passenger: String
    let zones: Int
}
