import Foundation
import Tramway

let port = Int(ProcessInfo.processInfo.environment["PORT"] ?? "8080")!
try await buildApplication(port: port).runService()
