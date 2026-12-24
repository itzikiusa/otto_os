import Foundation
import Tramway

let rows = listRoutes()
    .replacingOccurrences(of: "/*/", with: "/{}/")
try (rows + "GET\t/assets/{path...}\tstatic\nGET\t/live\twebsocket\n").write(toFile: "routes.tsv", atomically: true, encoding: .utf8)
try await buildApplication(port: Int(ProcessInfo.processInfo.environment["PORT"]!)!).runService()
