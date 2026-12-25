import Foundation

/// Where the app is: signed out, signed in but refused by the server, or in.
nonisolated enum SessionState: Sendable, Equatable {
    case signedOut(SignInState)
    /// The server answered `not_allowed`: this account may not use it.
    case notAllowed(email: String, server: String)
    case signedIn
}

nonisolated struct SignInState: Sendable, Equatable {
    /// Prefilled in the "Server" disclosure.
    var server: ServerAddresses
    var lastEmail: String?
}

/// Which Nanode to talk to.
nonisolated struct ServerAddresses: Sendable, Hashable {
    var controlPlaneURL: String
    var supabaseURL: String
    var publishableKey: String

    /// `scripts/dev-up.sh`: the control plane on 127.0.0.1:8080. The fake
    /// Supabase Auth listens on a random port with a key made at start, so
    /// those two are left for the user to paste from the script's output.
    static let localStack = ServerAddresses(
        controlPlaneURL: "http://127.0.0.1:8080",
        supabaseURL: "http://127.0.0.1:",
        publishableKey: ""
    )

    static let empty = ServerAddresses(controlPlaneURL: "", supabaseURL: "", publishableKey: "")

    /// Both URLs are http(s) with a host, and there is a key.
    var isComplete: Bool {
        Self.isWebURL(controlPlaneURL) && Self.isWebURL(supabaseURL)
            && !publishableKey.trimmingCharacters(in: .whitespaces).isEmpty
    }

    private static func isWebURL(_ string: String) -> Bool {
        guard let url = URL(string: string.trimmingCharacters(in: .whitespaces)),
            let scheme = url.scheme, scheme == "http" || scheme == "https",
            let host = url.host, !host.isEmpty
        else { return false }
        // The local stack's preset leaves the port for the user to fill in.
        return !string.hasSuffix(":")
    }
}
