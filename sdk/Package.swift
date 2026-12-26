// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "Dormer",
    platforms: [.macOS(.v14)],
    products: [.library(name: "Dormer", targets: ["Dormer"])],
    targets: [
        .binaryTarget(name: "CDormer", path: "CDormer.xcframework"),
        .target(name: "Dormer", dependencies: ["CDormer"])
    ]
)
