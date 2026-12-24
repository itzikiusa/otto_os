import Bakery
import Foundation
import Kitura

/// Value of a stored property, also of the ones the framework does not publish.
func field(_ value: Any, _ name: String) -> Any? {
    Mirror(reflecting: value).children.first { $0.label == name }?.value
}

/// Walks the routing elements of a router and of the routers below it.
func rows(_ router: Router, _ prefix: String) -> [String] {
    var found: [String] = []
    for element in field(router, "elements") as? [Any] ?? [] {
        let pattern = field(element, "pattern") as? String ?? ""
        let method = String(describing: field(element, "method")!).uppercased()
        for middleware in field(element, "middlewares") as? [Any] ?? [] {
            let path = prefix + (pattern == "/" && !prefix.isEmpty ? "" : pattern)
            if let below = middleware as? Router {
                found += rows(below, path)
            } else if middleware is StaticFileServer {
                found.append("GET\t\(path)/*\tstatic")
            } else if String(describing: type(of: middleware)) == "RouterMiddlewareGenerator" {
                found.append("\(method == "ALL" ? "ANY" : method)\t\(path.isEmpty ? "/" : path)")
            }
        }
    }
    return found
}

let router = buildRouter()
try (rows(router, "").joined(separator: "\n") + "\n").write(toFile: "routes.tsv", atomically: true, encoding: .utf8)
try router.swaggerJSON!.write(toFile: "swagger.json", atomically: true, encoding: .utf8)
Kitura.addHTTPServer(onPort: Int(ProcessInfo.processInfo.environment["PORT"]!)!, onAddress: "127.0.0.1", with: router)
Kitura.run()
