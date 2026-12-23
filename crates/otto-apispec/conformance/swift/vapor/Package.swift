// swift-tools-version:6.0
import PackageDescription

let package = Package(
    name: "ferryline",
    platforms: [.macOS(.v14)],
    dependencies: [
        .package(url: "https://github.com/vapor/vapor.git", from: "4.115.0"),
    ],
    targets: [
        .target(name: "Ferry", dependencies: [.product(name: "Vapor", package: "vapor")]),
        .executableTarget(name: "Run", dependencies: ["Ferry"]),
    ],
    swiftLanguageModes: [.v5]
)
