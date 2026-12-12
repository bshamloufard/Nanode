//! Every error code of both wire protocols: client-protocol.md, Codes, and
//! daemon-protocol.md, Codes. The constants are the wire strings; [`ErrorCode`]
//! is the same list as an enum for code that branches on a code.

// Client protocol (client-protocol.md, Codes), in its order.

/// HTTP 400. Malformed JSON, a missing or wrongly typed field, or `after_seq` with `before_seq`.
/// Daemon protocol: `res` either way, missing or malformed params.
pub const INVALID_REQUEST: &str = "invalid_request";
/// HTTP 400. A setting outside its range.
pub const SETTING_OUT_OF_RANGE: &str = "setting_out_of_range";
/// HTTP 400. A model that `GET /v1/models` does not list.
pub const UNKNOWN_MODEL: &str = "unknown_model";
/// HTTP 400; turn. The model's provider has no account of the user's
/// connected and the server has no key for it. Also the model proxy's 403.
pub const MODEL_ACCOUNT_MISSING: &str = "model_account_missing";
/// HTTP 400. The provider refused the API key given.
pub const INVALID_API_KEY: &str = "invalid_api_key";
/// HTTP 400. The ChatGPT sign-in did not grant use of the plan.
pub const PLAN_NOT_ELIGIBLE: &str = "plan_not_eligible";
/// HTTP 400. The repository is not in any of the user's GitHub App installations.
pub const REPO_NOT_ACCESSIBLE: &str = "repo_not_accessible";
/// HTTP 401. Token missing, invalid or expired. Also the git proxy's 401.
pub const UNAUTHORIZED: &str = "unauthorized";
/// HTTP 404. No such thread, or another user's.
pub const THREAD_NOT_FOUND: &str = "thread_not_found";
/// HTTP 404. No such approval in this thread. Also `res` to `approval.cancel`.
pub const APPROVAL_NOT_FOUND: &str = "approval_not_found";
/// HTTP 404. No such artifact in this thread, or its bytes have expired. Also `res` to `artifact.commit`.
pub const ARTIFACT_NOT_FOUND: &str = "artifact_not_found";
/// HTTP 404. `term.open` named a terminal that does not exist. Also `res` from the daemon.
pub const TERMINAL_NOT_FOUND: &str = "terminal_not_found";
/// HTTP 409. One more terminal or attach than a socket, a thread or a
/// machine may have. Also `res` to `term.open`.
pub const TERMINAL_LIMIT: &str = "terminal_limit";
/// HTTP 404. `GET …/files` named a path that does not exist. Also `res` to `fs.read`.
pub const PATH_NOT_FOUND: &str = "path_not_found";
/// HTTP 403. `DELETE /v1/me` with a token issued more than 5 minutes ago.
pub const RECENT_SIGN_IN_REQUIRED: &str = "recent_sign_in_required";
/// HTTP 403. The signed-in user is not one the operator lets use this
/// service (`NANODE_ALLOWED_USERS`), or signed in anonymously.
pub const NOT_ALLOWED: &str = "not_allowed";
/// HTTP 404. No such route, or no task with that id in the thread's
/// machine. Also `res` to `task.read`, `task.stop`.
pub const NOT_FOUND: &str = "not_found";
/// HTTP 409. `POST /v1/threads` with an `id` another user holds.
pub const THREAD_ID_TAKEN: &str = "thread_id_taken";
/// HTTP 409. A decision on an approval that already has a different one.
pub const APPROVAL_ALREADY_RESOLVED: &str = "approval_already_resolved";
/// HTTP 409. Files, diff, tasks or live view asked of a thread that is not `active`.
pub const THREAD_NOT_ACTIVE: &str = "thread_not_active";
/// HTTP 409. Any request but `DELETE /v1/me` while the user's account is
/// being deleted, or with a token issued before a deletion finished.
pub const ACCOUNT_DELETING: &str = "account_deleting";
/// HTTP 409. Any change to a thread that is `deleting`.
pub const THREAD_DELETING: &str = "thread_deleting";
/// HTTP 409. The thread's sandbox cannot show a desktop. Also `res` to `desktop.*`.
pub const DESKTOP_UNAVAILABLE: &str = "desktop_unavailable";
/// HTTP 409. `POST …/pause` while a turn runs or inputs wait for one.
pub const TURN_OPEN: &str = "turn_open";
/// HTTP 413. A message `text` over 128 KiB, or a secret value over 64 KiB.
pub const PAYLOAD_TOO_LARGE: &str = "payload_too_large";
/// HTTP 429; turn. Too many requests, or the model provider's rate limit after retries.
pub const RATE_LIMITED: &str = "rate_limited";
/// HTTP 500. A fault in the control plane. Daemon protocol: a fault on the answering side.
pub const INTERNAL: &str = "internal";
/// HTTP 502. GitHub did not answer as expected. Also `res` to `pr.open` and the git proxy's 502.
pub const GITHUB_ERROR: &str = "github_error";
/// HTTP 503. The control plane cannot serve this now; retry with backoff.
pub const UNAVAILABLE: &str = "unavailable";
/// Turn. The daemon was gone for 120 seconds, or did not close a turn after an abort.
pub const DAEMON_LOST: &str = "daemon_lost";
/// Turn. The daemon restarted with the turn open.
pub const DAEMON_RESTARTED: &str = "daemon_restarted";
/// Turn. The harness process died during the turn.
pub const HARNESS_CRASHED: &str = "harness_crashed";
/// Turn. The model proxy refused the sandbox's token. Also the model proxy's 401.
pub const PROXY_UNAUTHORIZED: &str = "proxy_unauthorized";
/// Turn; notice. The thread or monthly budget is spent. Also the model proxy's 402.
pub const BUDGET_EXCEEDED: &str = "budget_exceeded";
/// Turn. The model provider was overloaded.
pub const OVERLOADED: &str = "overloaded";
/// Turn. The user's ChatGPT plan reached its usage limit.
pub const USAGE_LIMIT: &str = "usage_limit";
/// Turn. Any other model failure.
pub const MODEL_ERROR: &str = "model_error";
/// Notice. A model call failed and is being retried.
pub const MODEL_RETRY: &str = "model_retry";
/// Notice. Retries of a model call ran out.
pub const MODEL_RETRY_EXHAUSTED: &str = "model_retry_exhausted";
/// Notice. Nanode's harness extension reported an error.
pub const EXTENSION_ERROR: &str = "extension_error";
/// Notice. A message from Nanode's harness extension.
pub const EXTENSION_NOTIFY: &str = "extension_notify";
/// Notice. The harness handled an input without starting a turn.
pub const INPUT_HANDLED: &str = "input_handled";
/// Notice. The harness refused an input.
pub const INPUT_REFUSED: &str = "input_refused";
/// Notice. The harness was restarted after it died.
pub const HARNESS_RESTARTED: &str = "harness_restarted";
/// Notice. The harness could not switch to the thread's new model; it runs on the one it had.
pub const MODEL_UNCHANGED: &str = "model_unchanged";
/// Notice. The harness died three times in five minutes and is not restarted.
/// Also `res` from the daemon.
pub const HARNESS_UNAVAILABLE: &str = "harness_unavailable";
/// Notice. A step of the environment recipe failed after a restore.
pub const SETUP_STEP_FAILED: &str = "setup_step_failed";
/// Notice. Files a restore deliberately did not bring back.
pub const FILES_NOT_RESTORED: &str = "files_not_restored";
/// Notice. The thread was restored from a capsule older than its latest work.
pub const RESTORED_OLDER_CAPSULE: &str = "restored_older_capsule";
/// Notice. The agent's processes run as root (local development only).
pub const AGENT_RUNS_AS_ROOT: &str = "agent_runs_as_root";
/// Notice. A capsule attempt failed; the next is put off.
pub const CAPSULE_FAILING: &str = "capsule_failing";
/// Notice. The latest capsule left something out, so the machine is kept.
pub const CAPSULE_INCOMPLETE: &str = "capsule_incomplete";
/// Notice. The sandbox provider has no room; the thread waits and is tried
/// again.
pub const PROVIDER_BUSY: &str = "provider_busy";
/// Notice. CI failed again on a branch the thread pushed after three
/// triggers in a row; the agent is not woken for it again.
pub const CI_TRIGGER_LIMIT: &str = "ci_trigger_limit";

// Daemon protocol only (daemon-protocol.md, Codes).

/// `res` either way. A method this side does not serve.
pub const UNKNOWN_METHOD: &str = "unknown_method";
/// `res` from the control plane. Over a quota.
pub const QUOTA_EXCEEDED: &str = "quota_exceeded";
/// `res` to `capsule.commit`. Wrong `thread_id`, a malformed blob reference, or an unknown `schema`.
pub const MANIFEST_INVALID: &str = "manifest_invalid";
/// `res` to `capsule.commit`. A referenced blob is not in storage.
pub const BLOB_MISSING: &str = "blob_missing";
/// `res` to `capsule.begin`, `capsule.commit`. A blob over the per-blob cap.
pub const BLOB_TOO_LARGE: &str = "blob_too_large";
/// `res` to `pr.open`; git proxy 404. The repository is not the thread's.
pub const REPO_NOT_ATTACHED: &str = "repo_not_attached";
/// Model and git proxy 403. The thread is not `waking`, `active` or `pausing`.
pub const THREAD_NOT_RUNNING: &str = "thread_not_running";
/// Git proxy `report-status`. A push to the default branch without a matching approval.
pub const APPROVAL_REQUIRED: &str = "approval_required";
/// Git proxy `report-status`, or 403. A push that updates a ref outside `refs/heads/`.
pub const REF_NOT_ALLOWED: &str = "ref_not_allowed";

/// Every code above, client protocol first.
pub const ALL: &[&str] = &[
    INVALID_REQUEST,
    SETTING_OUT_OF_RANGE,
    UNKNOWN_MODEL,
    MODEL_ACCOUNT_MISSING,
    INVALID_API_KEY,
    PLAN_NOT_ELIGIBLE,
    REPO_NOT_ACCESSIBLE,
    UNAUTHORIZED,
    THREAD_NOT_FOUND,
    APPROVAL_NOT_FOUND,
    ARTIFACT_NOT_FOUND,
    TERMINAL_NOT_FOUND,
    TERMINAL_LIMIT,
    PATH_NOT_FOUND,
    RECENT_SIGN_IN_REQUIRED,
    NOT_ALLOWED,
    NOT_FOUND,
    THREAD_ID_TAKEN,
    APPROVAL_ALREADY_RESOLVED,
    THREAD_NOT_ACTIVE,
    ACCOUNT_DELETING,
    THREAD_DELETING,
    DESKTOP_UNAVAILABLE,
    TURN_OPEN,
    PAYLOAD_TOO_LARGE,
    RATE_LIMITED,
    INTERNAL,
    GITHUB_ERROR,
    UNAVAILABLE,
    DAEMON_LOST,
    DAEMON_RESTARTED,
    HARNESS_CRASHED,
    PROXY_UNAUTHORIZED,
    BUDGET_EXCEEDED,
    OVERLOADED,
    USAGE_LIMIT,
    MODEL_ERROR,
    MODEL_RETRY,
    MODEL_RETRY_EXHAUSTED,
    EXTENSION_ERROR,
    EXTENSION_NOTIFY,
    INPUT_HANDLED,
    INPUT_REFUSED,
    HARNESS_RESTARTED,
    MODEL_UNCHANGED,
    HARNESS_UNAVAILABLE,
    SETUP_STEP_FAILED,
    FILES_NOT_RESTORED,
    RESTORED_OLDER_CAPSULE,
    AGENT_RUNS_AS_ROOT,
    CAPSULE_FAILING,
    CAPSULE_INCOMPLETE,
    PROVIDER_BUSY,
    CI_TRIGGER_LIMIT,
    UNKNOWN_METHOD,
    QUOTA_EXCEEDED,
    MANIFEST_INVALID,
    BLOB_MISSING,
    BLOB_TOO_LARGE,
    REPO_NOT_ATTACHED,
    THREAD_NOT_RUNNING,
    APPROVAL_REQUIRED,
    REF_NOT_ALLOWED,
];

string_enum! {
    /// A stable error code. A code this build does not know is kept; a reader
    /// that meets one acts on the HTTP status or close code alone (README,
    /// Error codes).
    pub enum ErrorCode {
        /// See [`INVALID_REQUEST`].
        InvalidRequest => "invalid_request",
        /// See [`SETTING_OUT_OF_RANGE`].
        SettingOutOfRange => "setting_out_of_range",
        /// See [`UNKNOWN_MODEL`].
        UnknownModel => "unknown_model",
        /// See [`MODEL_ACCOUNT_MISSING`].
        ModelAccountMissing => "model_account_missing",
        /// See [`INVALID_API_KEY`].
        InvalidApiKey => "invalid_api_key",
        /// See [`PLAN_NOT_ELIGIBLE`].
        PlanNotEligible => "plan_not_eligible",
        /// See [`REPO_NOT_ACCESSIBLE`].
        RepoNotAccessible => "repo_not_accessible",
        /// See [`UNAUTHORIZED`].
        Unauthorized => "unauthorized",
        /// See [`THREAD_NOT_FOUND`].
        ThreadNotFound => "thread_not_found",
        /// See [`APPROVAL_NOT_FOUND`].
        ApprovalNotFound => "approval_not_found",
        /// See [`ARTIFACT_NOT_FOUND`].
        ArtifactNotFound => "artifact_not_found",
        /// See [`TERMINAL_NOT_FOUND`].
        TerminalNotFound => "terminal_not_found",
        /// See [`TERMINAL_LIMIT`].
        TerminalLimit => "terminal_limit",
        /// See [`PATH_NOT_FOUND`].
        PathNotFound => "path_not_found",
        /// See [`RECENT_SIGN_IN_REQUIRED`].
        RecentSignInRequired => "recent_sign_in_required",
        /// See [`NOT_ALLOWED`].
        NotAllowed => "not_allowed",
        /// See [`NOT_FOUND`].
        NotFound => "not_found",
        /// See [`THREAD_ID_TAKEN`].
        ThreadIdTaken => "thread_id_taken",
        /// See [`APPROVAL_ALREADY_RESOLVED`].
        ApprovalAlreadyResolved => "approval_already_resolved",
        /// See [`THREAD_NOT_ACTIVE`].
        ThreadNotActive => "thread_not_active",
        /// See [`ACCOUNT_DELETING`].
        AccountDeleting => "account_deleting",
        /// See [`THREAD_DELETING`].
        ThreadDeleting => "thread_deleting",
        /// See [`DESKTOP_UNAVAILABLE`].
        DesktopUnavailable => "desktop_unavailable",
        /// See [`TURN_OPEN`].
        TurnOpen => "turn_open",
        /// See [`PAYLOAD_TOO_LARGE`].
        PayloadTooLarge => "payload_too_large",
        /// See [`RATE_LIMITED`].
        RateLimited => "rate_limited",
        /// See [`INTERNAL`].
        Internal => "internal",
        /// See [`GITHUB_ERROR`].
        GithubError => "github_error",
        /// See [`UNAVAILABLE`].
        Unavailable => "unavailable",
        /// See [`DAEMON_LOST`].
        DaemonLost => "daemon_lost",
        /// See [`DAEMON_RESTARTED`].
        DaemonRestarted => "daemon_restarted",
        /// See [`HARNESS_CRASHED`].
        HarnessCrashed => "harness_crashed",
        /// See [`PROXY_UNAUTHORIZED`].
        ProxyUnauthorized => "proxy_unauthorized",
        /// See [`BUDGET_EXCEEDED`].
        BudgetExceeded => "budget_exceeded",
        /// See [`OVERLOADED`].
        Overloaded => "overloaded",
        /// See [`USAGE_LIMIT`].
        UsageLimit => "usage_limit",
        /// See [`MODEL_ERROR`].
        ModelError => "model_error",
        /// See [`MODEL_RETRY`].
        ModelRetry => "model_retry",
        /// See [`MODEL_RETRY_EXHAUSTED`].
        ModelRetryExhausted => "model_retry_exhausted",
        /// See [`EXTENSION_ERROR`].
        ExtensionError => "extension_error",
        /// See [`EXTENSION_NOTIFY`].
        ExtensionNotify => "extension_notify",
        /// See [`INPUT_HANDLED`].
        InputHandled => "input_handled",
        /// See [`INPUT_REFUSED`].
        InputRefused => "input_refused",
        /// See [`HARNESS_RESTARTED`].
        HarnessRestarted => "harness_restarted",
        /// See [`MODEL_UNCHANGED`].
        ModelUnchanged => "model_unchanged",
        /// See [`HARNESS_UNAVAILABLE`].
        HarnessUnavailable => "harness_unavailable",
        /// See [`SETUP_STEP_FAILED`].
        SetupStepFailed => "setup_step_failed",
        /// See [`FILES_NOT_RESTORED`].
        FilesNotRestored => "files_not_restored",
        /// See [`RESTORED_OLDER_CAPSULE`].
        RestoredOlderCapsule => "restored_older_capsule",
        /// See [`AGENT_RUNS_AS_ROOT`].
        AgentRunsAsRoot => "agent_runs_as_root",
        /// See [`CAPSULE_FAILING`].
        CapsuleFailing => "capsule_failing",
        /// See [`CAPSULE_INCOMPLETE`].
        CapsuleIncomplete => "capsule_incomplete",
        /// See [`PROVIDER_BUSY`].
        ProviderBusy => "provider_busy",
        /// See [`CI_TRIGGER_LIMIT`].
        CiTriggerLimit => "ci_trigger_limit",
        /// See [`UNKNOWN_METHOD`].
        UnknownMethod => "unknown_method",
        /// See [`QUOTA_EXCEEDED`].
        QuotaExceeded => "quota_exceeded",
        /// See [`MANIFEST_INVALID`].
        ManifestInvalid => "manifest_invalid",
        /// See [`BLOB_MISSING`].
        BlobMissing => "blob_missing",
        /// See [`BLOB_TOO_LARGE`].
        BlobTooLarge => "blob_too_large",
        /// See [`REPO_NOT_ATTACHED`].
        RepoNotAttached => "repo_not_attached",
        /// See [`THREAD_NOT_RUNNING`].
        ThreadNotRunning => "thread_not_running",
        /// See [`APPROVAL_REQUIRED`].
        ApprovalRequired => "approval_required",
        /// See [`REF_NOT_ALLOWED`].
        RefNotAllowed => "ref_not_allowed",
    }
}

impl ErrorCode {
    /// The HTTP status the client API answers with this code
    /// (client-protocol.md, Codes), or `None` for a code that only appears in
    /// a turn, a notice or the daemon protocol.
    pub fn client_http_status(&self) -> Option<u16> {
        use ErrorCode::*;
        Some(match self {
            InvalidRequest | SettingOutOfRange | UnknownModel | ModelAccountMissing | InvalidApiKey
            | PlanNotEligible | RepoNotAccessible => 400,
            Unauthorized => 401,
            RecentSignInRequired | NotAllowed => 403,
            ThreadNotFound | ApprovalNotFound | ArtifactNotFound | TerminalNotFound | PathNotFound
            | NotFound => 404,
            ThreadIdTaken
            | ApprovalAlreadyResolved
            | ThreadNotActive
            | AccountDeleting
            | ThreadDeleting
            | TerminalLimit
            | DesktopUnavailable
            | TurnOpen => 409,
            PayloadTooLarge => 413,
            RateLimited => 429,
            Internal => 500,
            GithubError | ModelError => 502,
            Unavailable => 503,
            _ => return None,
        })
    }

    /// The HTTP status the model proxy or the git proxy answers with this code
    /// (daemon-protocol.md, Codes), or `None`.
    pub fn proxy_http_status(&self) -> Option<u16> {
        use ErrorCode::*;
        Some(match self {
            Unauthorized | ProxyUnauthorized => 401,
            BudgetExceeded => 402,
            ThreadNotRunning | ModelAccountMissing => 403,
            RepoNotAttached => 404,
            GithubError => 502,
            _ => return None,
        })
    }

    /// Whether the daemon may retry a request that failed with this code
    /// under the same `key` (daemon-protocol.md, Codes: only `internal`).
    pub fn is_retryable_daemon_error(&self) -> bool {
        matches!(self, ErrorCode::Internal)
    }
}

/// The `ng` line the git proxy writes in `report-status` for a ref update
/// that lacks an approval (daemon-protocol.md, Git, step 3), without the
/// pkt-line length prefix.
pub fn approval_required_status_line(git_ref: &str, branch: &str) -> String {
    format!("ng {git_ref} {APPROVAL_REQUIRED}: pushing to {branch} needs approval (push_default_branch)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_and_enum_agree() {
        assert_eq!(ALL, ErrorCode::KNOWN);
        for code in ALL {
            assert!(ErrorCode::from(*code).is_known(), "{code}");
        }
        let mut sorted = ALL.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ALL.len(), "duplicate code");
    }

    #[test]
    fn statuses_follow_the_tables() {
        assert_eq!(ErrorCode::ThreadNotFound.client_http_status(), Some(404));
        assert_eq!(ErrorCode::PayloadTooLarge.client_http_status(), Some(413));
        assert_eq!(ErrorCode::DaemonLost.client_http_status(), None);
        assert_eq!(ErrorCode::BudgetExceeded.proxy_http_status(), Some(402));
        assert_eq!(ErrorCode::from("future_code").client_http_status(), None);
    }

    #[test]
    fn status_line() {
        assert_eq!(
            approval_required_status_line("refs/heads/main", "main"),
            "ng refs/heads/main approval_required: pushing to main needs approval (push_default_branch)"
        );
    }
}
