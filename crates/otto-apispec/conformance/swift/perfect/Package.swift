// swift-tools-version:5.5
import PackageDescription

let package = Package(
    name: "library",
    dependencies: [
        .package(url: "https://github.com/PerfectlySoft/Perfect-HTTPServer.git", from: "3.0.0"),
    ],
    targets: [
        .target(name: "Library", dependencies: [.product(name: "PerfectHTTPServer", package: "Perfect-HTTPServer")]),
        .executableTarget(name: "Run", dependencies: ["Library"]),
    ]
)
