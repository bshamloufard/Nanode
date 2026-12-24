// swift-tools-version: 6.2
//
// NanodeKit: the iOS app's code with no UI.
//
// - NanodeProto: every type the phone exchanges with the control plane, a
//   port of crates/nanode-proto (client protocol and event schema).
// - NanodeSync: ThreadLog, a port of crates/nanode-cli/src/log.rs.
// - NanodeClient: sign-in, the HTTP API, the socket, the on-device store
//   (the system SQLite) and the SyncEngine that joins them
//   (docs/history/specs/ios-b-client.md).

import PackageDescription

let package = Package(
    name: "NanodeKit",
    platforms: [.iOS(.v26), .macOS(.v15)],
    products: [
        .library(name: "NanodeProto", targets: ["NanodeProto"]),
        .library(name: "NanodeSync", targets: ["NanodeSync"]),
        .library(name: "NanodeClient", targets: ["NanodeClient"]),
    ],
    targets: [
        .target(name: "NanodeProto"),
        .target(name: "NanodeSync", dependencies: ["NanodeProto"]),
        .target(
            name: "NanodeClient",
            dependencies: ["NanodeProto", "NanodeSync"],
            linkerSettings: [.linkedLibrary("sqlite3")]
        ),
        .testTarget(name: "NanodeProtoTests", dependencies: ["NanodeProto"]),
        .testTarget(name: "NanodeSyncTests", dependencies: ["NanodeSync", "NanodeProto"]),
        .testTarget(name: "NanodeClientTests", dependencies: ["NanodeClient", "NanodeSync", "NanodeProto"]),
    ],
    swiftLanguageModes: [.v6]
)
