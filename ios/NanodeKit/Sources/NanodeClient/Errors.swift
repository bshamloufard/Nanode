import Foundation
import NanodeProto

/// Why the signed-in session ended. The interface goes back to sign-in.
public enum SessionEndReason: Sendable, Hashable {
    /// Supabase refused the refresh token, or the control plane kept
    /// refusing the token (three 4401 closes in a row): sign in again.
    case signInAgain
    /// The operator has not listed this user (403 `not_allowed`, or 4403
    /// answered by `not_allowed`): say so, offer sign out, do not retry.
    case notAllowed
    /// The account is being or was deleted (409 `account_deleting`, or 4403
    /// answered by `account_deleting`): signed out.
    case accountDeleting
    /// The user signed out on this device.
    case signedOut
}

/// Client-side codes, for an ``APIError`` that did not come from the
/// control plane (`status` 0). They are not in the contract and are never
/// sent.
extension ErrorCode {
    /// No answer: the network, a timeout, a refused connection.
    public static let clientNetwork: Self = "client.network"
    /// An answer that does not parse as the contract says.
    public static let clientDecoding: Self = "client.decoding"
    /// There is no session (signed out, or the session ended).
    public static let clientSignedOut: Self = "client.signed_out"
    /// The device's store failed.
    public static let clientStore: Self = "client.store"
    /// The socket's close code says not to retry unchanged (4400).
    public static let clientSocketRefused: Self = "client.socket_refused"
}

/// An error from the control plane (`status` is its HTTP status and `code`
/// the contract's code, kept as received when unknown), or from reaching it
/// (`status` 0 and a `client.*` code). Its description never holds a token,
/// a signed URL or a request body.
public struct APIError: Error, Hashable, Sendable, CustomStringConvertible {
    /// The HTTP status, or 0 when no answer came.
    public var status: Int
    /// The contract's code (an unknown one is kept), or a `client.*` code.
    public var code: ErrorCode
    /// For people.
    public var message: String
    /// `Retry-After`, when the answer had one.
    public var retryAfter: Duration?

    public init(status: Int, code: ErrorCode, message: String, retryAfter: Duration? = nil) {
        self.status = status
        self.code = code
        self.message = message
        self.retryAfter = retryAfter
    }

    public var description: String {
        status == 0 ? "\(message) (\(code))" : "\(message) (\(code), HTTP \(status))"
    }

    /// No answer came.
    public var isNetwork: Bool { code == .clientNetwork }

    static func network(_ error: any Error) -> APIError {
        // Never the error's own text: URLError's carries the URL, which may
        // be a signed one.
        let detail: String
        if let url = error as? URLError {
            detail = "URLError \(url.code.rawValue)"
        } else if error is CancellationError {
            detail = "cancelled"
        } else {
            detail = String(describing: type(of: error))
        }
        return APIError(status: 0, code: .clientNetwork, message: "Cannot reach the server (\(detail)).")
    }

    static func decoding(_ what: String) -> APIError {
        APIError(status: 0, code: .clientDecoding, message: "The server's answer to \(what) does not parse.")
    }

    static let signedOut = APIError(status: 0, code: .clientSignedOut, message: "Not signed in.")

    static func store(_ error: any Error) -> APIError {
        APIError(status: 0, code: .clientStore, message: "The device's store failed: \(error).")
    }

    /// A refusal that will not change if the same request is sent again.
    /// `client.signed_out` is not one: the server never refused anything (a
    /// Keychain failure, or a session that ended and stops the engine).
    var isPermanent: Bool {
        switch code {
        case .invalidRequest, .payloadTooLarge, .threadNotFound, .threadDeleting, .notAllowed, .accountDeleting:
            return true
        default:
            // A 400 refuses the request itself, whatever its code
            // (`unknown_model`, `model_account_missing`, one added later).
            if status == 400 { return true }
            if code.isKnown { return false }
            // An unknown code: by its status.
            return [404, 413].contains(status)
        }
    }
}

/// Errors of ``AuthSession``. None holds a token or a password.
public enum AuthError: Error, Hashable, Sendable, CustomStringConvertible {
    /// There is no session: sign in.
    case notSignedIn
    /// The session ended (the refresh token was refused): sign in again.
    case sessionEnded(SessionEndReason)
    /// Supabase refused the sign-in (wrong email or password, …).
    case rejected(status: Int, message: String)
    /// Supabase answered something else that is not a session.
    case server(status: Int, message: String)
    /// No answer from Supabase.
    case network(String)
    /// The Keychain refused to keep the session.
    case keychain(Int32)
    /// The configuration cannot make a request.
    case configuration(String)

    public var description: String {
        switch self {
        case .notSignedIn: "Not signed in."
        case .sessionEnded(let why): "The session ended (\(why)); sign in again."
        case .rejected(let status, let message): "Sign-in refused (HTTP \(status)): \(message)"
        case .server(let status, let message): "Supabase Auth answered HTTP \(status): \(message)"
        case .network(let detail): "Cannot reach Supabase Auth (\(detail))."
        case .keychain(let status): "The Keychain refused the session (OSStatus \(status))."
        case .configuration(let detail): "Bad server configuration: \(detail)."
        }
    }
}

/// Errors of ``Store``.
public enum StoreError: Error, Hashable, Sendable, CustomStringConvertible {
    /// SQLite failed: its result code and message (no data).
    case sqlite(code: Int32, message: String)
    /// The store was wiped or closed.
    case closed
    /// An event would not continue the thread's stored range.
    case notContiguous(threadID: String, expected: Int64, got: Int64)
    /// A stored row does not parse.
    case corrupt(String)
    /// A failure injected by a test.
    case injected
    /// The file was written by a newer build (its `user_version`): wipe it
    /// and resync.
    case unsupportedVersion(Int64)

    public var description: String {
        switch self {
        case .sqlite(let code, let message): "SQLite error \(code): \(message)"
        case .closed: "The store is closed."
        case .notContiguous(let thread, let expected, let got):
            "Event \(got) does not continue thread \(thread)'s stored range (expected \(expected))."
        case .corrupt(let what): "A stored row does not parse: \(what)."
        case .injected: "An injected failure."
        case .unsupportedVersion(let v): "The store was written by a newer version of the app (schema \(v))."
        }
    }
}
