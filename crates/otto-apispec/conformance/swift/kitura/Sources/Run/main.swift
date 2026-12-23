import Bakery
import Foundation
import Kitura

let port = Int(ProcessInfo.processInfo.environment["PORT"] ?? "8080")!
Kitura.addHTTPServer(onPort: port, onAddress: "127.0.0.1", with: buildRouter())
Kitura.run()
