/// A stable error code: the `code` of an API error body, a WebSocket
/// `error` op, `turn.completed.error` and `notice` (client-protocol.md,
/// Codes; codes.rs). A code this build does not know is kept; a reader that
/// meets one acts on the HTTP status or close code alone.
///
/// The list is codes.rs's: the client protocol's codes in the contract's
/// order, then those only the daemon protocol uses.
public struct ErrorCode: OpenEnum, Error {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let invalidRequest: Self = "invalid_request"
    public static let settingOutOfRange: Self = "setting_out_of_range"
    public static let unknownModel: Self = "unknown_model"
    public static let repoNotAccessible: Self = "repo_not_accessible"
    public static let modelAccountMissing: Self = "model_account_missing"
    public static let invalidAPIKey: Self = "invalid_api_key"
    public static let planNotEligible: Self = "plan_not_eligible"
    public static let unauthorized: Self = "unauthorized"
    public static let threadNotFound: Self = "thread_not_found"
    public static let approvalNotFound: Self = "approval_not_found"
    public static let artifactNotFound: Self = "artifact_not_found"
    public static let terminalNotFound: Self = "terminal_not_found"
    public static let terminalLimit: Self = "terminal_limit"
    public static let pathNotFound: Self = "path_not_found"
    public static let recentSignInRequired: Self = "recent_sign_in_required"
    public static let notAllowed: Self = "not_allowed"
    public static let notFound: Self = "not_found"
    public static let threadIDTaken: Self = "thread_id_taken"
    public static let approvalAlreadyResolved: Self = "approval_already_resolved"
    public static let threadNotActive: Self = "thread_not_active"
    public static let accountDeleting: Self = "account_deleting"
    public static let threadDeleting: Self = "thread_deleting"
    public static let desktopUnavailable: Self = "desktop_unavailable"
    public static let turnOpen: Self = "turn_open"
    public static let payloadTooLarge: Self = "payload_too_large"
    public static let rateLimited: Self = "rate_limited"
    public static let `internal`: Self = "internal"
    public static let githubError: Self = "github_error"
    public static let unavailable: Self = "unavailable"
    public static let daemonLost: Self = "daemon_lost"
    public static let daemonRestarted: Self = "daemon_restarted"
    public static let harnessCrashed: Self = "harness_crashed"
    public static let proxyUnauthorized: Self = "proxy_unauthorized"
    public static let budgetExceeded: Self = "budget_exceeded"
    public static let overloaded: Self = "overloaded"
    public static let usageLimit: Self = "usage_limit"
    public static let modelError: Self = "model_error"
    public static let modelRetry: Self = "model_retry"
    public static let modelRetryExhausted: Self = "model_retry_exhausted"
    public static let extensionError: Self = "extension_error"
    public static let extensionNotify: Self = "extension_notify"
    public static let inputHandled: Self = "input_handled"
    public static let inputRefused: Self = "input_refused"
    public static let harnessRestarted: Self = "harness_restarted"
    public static let modelUnchanged: Self = "model_unchanged"
    public static let harnessUnavailable: Self = "harness_unavailable"
    public static let setupStepFailed: Self = "setup_step_failed"
    public static let filesNotRestored: Self = "files_not_restored"
    public static let restoredOlderCapsule: Self = "restored_older_capsule"
    public static let agentRunsAsRoot: Self = "agent_runs_as_root"
    public static let capsuleFailing: Self = "capsule_failing"
    public static let capsuleIncomplete: Self = "capsule_incomplete"
    public static let providerBusy: Self = "provider_busy"
    public static let ciTriggerLimit: Self = "ci_trigger_limit"
    public static let unknownMethod: Self = "unknown_method"
    public static let quotaExceeded: Self = "quota_exceeded"
    public static let manifestInvalid: Self = "manifest_invalid"
    public static let blobMissing: Self = "blob_missing"
    public static let blobTooLarge: Self = "blob_too_large"
    public static let repoNotAttached: Self = "repo_not_attached"
    public static let threadNotRunning: Self = "thread_not_running"
    public static let approvalRequired: Self = "approval_required"
    public static let refNotAllowed: Self = "ref_not_allowed"

    public static let known: [Self] = [
        .invalidRequest,
        .settingOutOfRange,
        .unknownModel,
        .repoNotAccessible,
        .modelAccountMissing,
        .invalidAPIKey,
        .planNotEligible,
        .unauthorized,
        .threadNotFound,
        .approvalNotFound,
        .artifactNotFound,
        .terminalNotFound,
        .terminalLimit,
        .pathNotFound,
        .recentSignInRequired,
        .notAllowed,
        .notFound,
        .threadIDTaken,
        .approvalAlreadyResolved,
        .threadNotActive,
        .accountDeleting,
        .threadDeleting,
        .desktopUnavailable,
        .turnOpen,
        .payloadTooLarge,
        .rateLimited,
        .`internal`,
        .githubError,
        .unavailable,
        .daemonLost,
        .daemonRestarted,
        .harnessCrashed,
        .proxyUnauthorized,
        .budgetExceeded,
        .overloaded,
        .usageLimit,
        .modelError,
        .modelRetry,
        .modelRetryExhausted,
        .extensionError,
        .extensionNotify,
        .inputHandled,
        .inputRefused,
        .harnessRestarted,
        .modelUnchanged,
        .harnessUnavailable,
        .setupStepFailed,
        .filesNotRestored,
        .restoredOlderCapsule,
        .agentRunsAsRoot,
        .capsuleFailing,
        .capsuleIncomplete,
        .providerBusy,
        .ciTriggerLimit,
        .unknownMethod,
        .quotaExceeded,
        .manifestInvalid,
        .blobMissing,
        .blobTooLarge,
        .repoNotAttached,
        .threadNotRunning,
        .approvalRequired,
        .refNotAllowed,
    ]

    /// The HTTP status the client API answers with this code, or `nil` for
    /// a code that only appears in a turn, a notice or the daemon protocol.
    public var httpStatus: Int? {
        switch self {
        case .invalidRequest, .settingOutOfRange, .unknownModel, .repoNotAccessible, .modelAccountMissing,
            .invalidAPIKey, .planNotEligible:
            400
        case .unauthorized: 401
        case .recentSignInRequired, .notAllowed: 403
        case .threadNotFound, .approvalNotFound, .artifactNotFound, .terminalNotFound, .pathNotFound, .notFound:
            404
        case .threadIDTaken, .approvalAlreadyResolved, .threadNotActive, .accountDeleting, .threadDeleting,
            .terminalLimit, .desktopUnavailable, .turnOpen:
            409
        case .payloadTooLarge: 413
        case .rateLimited: 429
        case .internal: 500
        case .githubError, .modelError: 502
        case .unavailable: 503
        default: nil
        }
    }
}

/// WebSocket close codes of the client socket (client-protocol.md, Closing).
public enum CloseCode {
    /// Normal: reconnect when the socket is next needed.
    public static let normal: Int = 1000
    /// Normal (going away).
    public static let goingAway: Int = 1001
    /// A frame too large (a terminal input frame over 64 KiB, or any frame
    /// over 1 MiB): a client bug; reconnect.
    public static let frameTooLarge: Int = 1009
    /// The server could not set the connection up: reconnect with backoff.
    public static let serverError: Int = 1011
    /// Server restarting: reconnect with backoff.
    public static let serverRestart: Int = 1012
    /// Missing or malformed `device_id`: fix the request; do not retry unchanged.
    public static let badRequest: Int = 4400
    /// Token missing, invalid or expired: refresh, then reconnect.
    public static let unauthorized: Int = 4401
    /// The account is being deleted: sign out, do not reconnect.
    public static let accountDeleting: Int = 4403
    /// The user may not use this service: sign out, do not reconnect. The
    /// same code as ``accountDeleting``.
    public static let notAllowed: Int = 4403
    /// Client too slow: reconnect and resubscribe.
    public static let tooSlow: Int = 4408
    /// Replaced by a newer socket from the same device: do not reconnect.
    public static let replaced: Int = 4409
    /// Too many connections for this user: back off.
    public static let tooManyConnections: Int = 4429

    /// What a client does after a close with `code`, as the contract's
    /// Closing table says.
    public enum Action: Sendable, Hashable {
        /// Reconnect when the socket is next needed (1000, 1001, 1009, and
        /// any code not in the table).
        case reconnect
        /// Reconnect with exponential backoff (1011, 1012, 4429).
        case reconnectWithBackoff
        /// Reconnect and resubscribe every open thread (4408).
        case reconnectAndResubscribe
        /// Refresh the session, then reconnect (4401).
        case refreshThenReconnect
        /// Treat as signed out; do not reconnect (4403).
        case signOut
        /// Do not reconnect from this socket (4409).
        case doNotReconnect
        /// A bug in the request; do not retry it unchanged (4400).
        case fixRequest
    }

    public static func action(for code: Int) -> Action {
        switch code {
        case serverError, serverRestart, tooManyConnections: .reconnectWithBackoff
        case tooSlow: .reconnectAndResubscribe
        case unauthorized: .refreshThenReconnect
        case accountDeleting: .signOut
        case replaced: .doNotReconnect
        case badRequest: .fixRequest
        default: .reconnect
        }
    }
}
