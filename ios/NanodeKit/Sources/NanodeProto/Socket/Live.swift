import Foundation

// What a phone's Live Activity is told (client-protocol.md, Live
// Activities; nanode-proto's client/live.rs). The control plane seals a
// `LiveNews` for one device and sends it through Apple, who cannot read it.
// It holds facts, as the event log has them, and no words: the phone words
// them as it words the thread itself.

/// The additional data the seal is bound to.
public let liveNewsSealContext = Data("nanode/live/v1".utf8)

/// `PUT /v1/devices/{device_id}/activity`.
public struct RegisterLiveActivityRequest: Codable, Hashable, Sendable {
    /// The activity's own push token, in hex.
    public var token: Secret
    /// The AES-256 key the device made for its news, in base64.
    public var key: Secret
    public var environment: APNSEnvironment
    /// The app's bundle id.
    public var bundleID: String
    /// When the device put the activity up.
    public var startedAt: Timestamp

    public init(token: Secret, key: Secret, environment: APNSEnvironment, bundleID: String, startedAt: Timestamp) {
        self.token = token
        self.key = key
        self.environment = environment
        self.bundleID = bundleID
        self.startedAt = startedAt
    }

    enum CodingKeys: String, CodingKey {
        case token, key, environment
        case bundleID = "bundle_id"
        case startedAt = "started_at"
    }
}

/// Everything the activity shows.
public struct LiveNews: Codable, Hashable, Sendable {
    /// Counts this activity's updates.
    public var n: Int64
    /// When the control plane wrote this.
    public var at: Timestamp
    /// The one that needs the user first, then the running ones, then the
    /// finished ones. At most three.
    public var threads: [LiveThread]
    /// How many more there are.
    public var more: Int

    public init(n: Int64, at: Timestamp, threads: [LiveThread], more: Int = 0) {
        self.n = n
        self.at = at
        self.threads = threads
        self.more = more
    }
}

/// Where a thread on the activity is.
public struct LivePhase: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    /// Its machine is being made or woken for an input.
    public static let starting: Self = "starting"
    public static let working: Self = "working"
    /// The turn is open and waits for a background task.
    public static let waiting: Self = "waiting"
    /// An approval waits for the user: `ask`.
    public static let asking: Self = "asking"
    /// The turn is over: `end`, or `problem` when it never began.
    public static let ended: Self = "ended"

    public static let known: [Self] = [.starting, .working, .waiting, .asking, .ended]
}

/// One thread on the activity. Long text in it is cut by the sender.
public struct LiveThread: Codable, Hashable, Sendable, Identifiable {
    public var id: UUIDString
    public var title: String
    public var phase: LivePhase
    /// When the turn began, or the input came that starts it.
    public var since: Timestamp
    /// When its clock stopped: the approval was asked for, or it ended.
    public var until: Timestamp?
    /// The main agent's last finished call in the turn.
    public var last: Item?
    /// What it is at now: its open item.
    public var now: Item?
    /// The title of the task a waiting turn waits for.
    public var task: String?
    /// The oldest approval that waits for the user. A detail that is not
    /// whole ends as a cut string does, or is null.
    public var ask: ApprovalRequested?
    public var end: TurnCompleted?
    /// The agent's last words in a turn that completed.
    public var said: String?
    /// Why the thread failed outside a turn.
    public var problem: String?
    /// The artifacts of the turn worth a button.
    public var pullRequest: UUIDString?
    public var video: UUIDString?

    public init(
        id: UUIDString, title: String, phase: LivePhase, since: Timestamp, until: Timestamp? = nil, last: Item? = nil,
        now: Item? = nil, task: String? = nil, ask: ApprovalRequested? = nil, end: TurnCompleted? = nil,
        said: String? = nil,
        problem: String? = nil, pullRequest: UUIDString? = nil, video: UUIDString? = nil
    ) {
        self.id = id
        self.title = title
        self.phase = phase
        self.since = since
        self.until = until
        self.last = last
        self.now = now
        self.task = task
        self.ask = ask
        self.end = end
        self.said = said
        self.problem = problem
        self.pullRequest = pullRequest
        self.video = video
    }

    enum CodingKeys: String, CodingKey {
        case id = "thread_id"
        case title, phase, since, until, last, now, task, ask, end, said, problem
        case pullRequest = "pull_request"
        case video
    }
}
