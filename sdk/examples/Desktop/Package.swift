// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "Desktop",
    platforms: [.macOS(.v14)],
    dependencies: [.package(name: "Dormer", path: "../..")],
    targets: [.executableTarget(name: "Desktop", dependencies: [
        .product(name: "Dormer", package: "Dormer")
    ])]
)
