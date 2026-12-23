// swift-tools-version:5.9
import PackageDescription

let package = Package(
    name: "bakery",
    platforms: [.macOS(.v12)],
    dependencies: [
        .package(url: "https://github.com/Kitura/Kitura.git", from: "3.0.1"),
    ],
    targets: [
        .target(name: "Bakery", dependencies: ["Kitura"]),
        .executableTarget(name: "Run", dependencies: ["Bakery"]),
    ]
)
