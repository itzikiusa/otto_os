import Foundation
import Library

try serve(allRoutes(), port: Int(ProcessInfo.processInfo.environment["PORT"] ?? "8080")!)
