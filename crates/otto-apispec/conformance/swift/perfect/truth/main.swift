import Foundation
import Library
import PerfectHTTP

/// Walks the stored routes, also the ones the framework does not publish.
func rows(_ routes: Routes, _ prefix: String) -> [String] {
    let fields = Dictionary(uniqueKeysWithValues: Mirror(reflecting: routes).children.map { ($0.label!, $0.value) })
    let base = prefix + (fields["baseUri"] as! String)
    var found: [String] = []
    for route in fields["routes"] as! [Route] {
        let slash = route.uri.hasSuffix("/") && !route.uri.isEmpty
        let path = "/" + (base + "/" + route.uri).split(separator: "/").joined(separator: "/")
        let whole = slash && path != "/" ? path + "/" : path
        let kind = whole.hasPrefix("/assets/") ? "\tstatic" : ""
        let shown = whole.replacingOccurrences(of: "/*/", with: "/{}/")
        if route.methods.count > 4 {
            found.append("ANY\t\(shown)")
        } else {
            found += route.methods.map { "\($0.description)\t\(shown)\(kind)" }
        }
    }
    for below in fields["moreRoutes"] as! [Routes] {
        found += rows(below, base == "/" ? "" : base)
    }
    return found
}

let routes = allRoutes()
try (rows(routes, "").joined(separator: "\n") + "\n").write(toFile: "routes.tsv", atomically: true, encoding: .utf8)
try serve(routes, port: Int(ProcessInfo.processInfo.environment["PORT"]!)!)
