import Ferry
import Foundation
import Vapor

let app = try await Application.make(Environment(name: "testing", arguments: ["truth"]))
app.logger.logLevel = .error
try configure(app)
let rows = app.routes.all.map { route -> String in
    var kind = ""
    if route.description.isEmpty == false, route.path.last?.description == "live" { kind = "websocket" }
    return "\(route.method.rawValue)\t/\(route.path.string)\t\(kind)"
}
try (rows.joined(separator: "\n") + "\n").write(toFile: "routes.tsv", atomically: true, encoding: .utf8)
app.http.server.configuration.hostname = "127.0.0.1"
app.http.server.configuration.port = Int(ProcessInfo.processInfo.environment["PORT"]!)!
try await app.server.start()
try await Task.sleep(for: .seconds(600))
