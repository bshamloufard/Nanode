// The enumerated fields of events.

/// What woke a thread with `trigger.received`.
public struct TriggerSource: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let githubCI: Self = "github_ci"
    public static let schedule: Self = "schedule"
    public static let webhook: Self = "webhook"
    /// An interrupted turn.
    public static let recovery: Self = "recovery"
    /// Another thread's agent started this thread; `ref` carries
    /// `parent_thread_id`.
    public static let thread: Self = "thread"

    public static let known: [Self] = [.githubCI, .schedule, .webhook, .recovery, .thread]
}

/// What started a turn (`turn.started.trigger`).
public struct TurnTrigger: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let user: Self = "user"
    public static let trigger: Self = "trigger"

    public static let known: [Self] = [.user, .trigger]
}

/// The level of a `notice`.
public struct NoticeLevel: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let info: Self = "info"
    public static let warning: Self = "warning"
    public static let error: Self = "error"

    public static let known: [Self] = [.info, .warning, .error]
}

/// The channel a tool acts through.
public struct ToolChannel: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let shell: Self = "shell"
    public static let files: Self = "files"
    public static let browser: Self = "browser"
    public static let pixels: Self = "pixels"
    public static let accessibility: Self = "accessibility"
    public static let nanode: Self = "nanode"
    /// A subagent the call started (`run_subagent`): its `output` is the
    /// subagent's final message.
    public static let agent: Self = "agent"
    public static let other: Self = "other"

    public static let known: [Self] = [.shell, .files, .browser, .pixels, .accessibility, .nanode, .agent, .other]
}

/// The status of a tool call.
public struct ToolStatus: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let running: Self = "running"
    public static let ok: Self = "ok"
    public static let error: Self = "error"

    public static let known: [Self] = [.running, .ok, .error]
}
