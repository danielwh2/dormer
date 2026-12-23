// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "BloodNativeKit",
    platforms: [.macOS(.v14)],
    products: [.library(name: "BloodNativeKit", targets: ["BloodNativeKit"])],
    targets: [
        .binaryTarget(name: "CBloodNativeKit", path: "CBloodNativeKit.xcframework"),
        .target(name: "BloodNativeKit", dependencies: ["CBloodNativeKit"])
    ]
)
