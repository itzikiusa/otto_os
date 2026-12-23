// swift-tools-version:6.2
import PackageDescription

let package = Package(
    name: "toyshop",
    platforms: [.macOS(.v15)],
    dependencies: [
        .package(url: "https://github.com/hummingbird-project/hummingbird.git", from: "2.29.0"),
    ],
    targets: [
        .target(name: "Toyshop", dependencies: [
            .product(name: "Hummingbird", package: "hummingbird"),
            .product(name: "HummingbirdRouter", package: "hummingbird"),
        ]),
        .executableTarget(name: "Run", dependencies: ["Toyshop"]),
    ],
    swiftLanguageModes: [.v5]
)
