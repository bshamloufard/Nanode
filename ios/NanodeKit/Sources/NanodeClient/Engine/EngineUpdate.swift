import Foundation
import NanodeProto
import NanodeSync


/// What the engine tells the interface, in order.
public enum EngineUpdate: Sendable, Hashable {
    case connection(ConnectionState)
    /// The whole thread list (archived ones included, `deleting` ones left
    /// out), newest activity first, with threads created on this device and
    /// not yet acknowledged synthesised from their outbox row (`rev` 0,
    /// `state` ``NanodeProto/ThreadState/pendingCreate``).
    case threads([NanodeThread])
    /// An open thread, whole: on ``SyncEngine/open(_:)`` and whenever its
    /// history is reset (a gap too large to fetch). Replaces everything the
    /// screen holds for it.
    case threadOpened(ThreadSnapshot)
    /// Events applied (and already stored), in order, continuing the last.
    case eventsAppended(threadID: UUIDString, events: [Event])
    /// Older events, in order, ending right before the first held.
    case eventsPrepended(threadID: UUIDString, events: [Event], hasOlder: Bool)
    /// ``SyncEngine/loadOlder(_:)`` ended with nothing to show for it. What
    /// is held stays, and it may be asked again; a `failure` says why.
    case olderEventsFailed(threadID: UUIDString)
    /// An open item's whole held text (at most 30 times a second per
    /// thread). An `item.completed` among `eventsAppended` ends it.
    case streaming(threadID: UUIDString, StreamingText)
    /// The same when several texts grew since the last update: one update,
    /// so that the interface is drawn once.
    case streamingTexts(threadID: UUIDString, [StreamingText])
    /// The thread's outbox rows, oldest first, after any change.
    case outbox(threadID: UUIDString, rows: [OutboxRow])
    /// Terminals, the desktop and the background tasks, from `caught_up`,
    /// the events and the task routes' answers.
    case live(threadID: UUIDString, terminals: [TerminalInfo], desktop: DesktopInfo?, tasks: [BackgroundTask])
    /// The thread is gone (deleted here or elsewhere, or `deleting`).
    case threadRemoved(UUIDString)
    /// The session ended; the engine has stopped.
    case sessionEnded(SessionEndReason)
    /// Something failed that the interface may show; `context` says what
    /// was being done (`threads.refresh`, `events.older`, `outbox.send`, …).
    case failure(context: String, APIError)
}

/// The socket's state, for the interface.
public enum ConnectionState: Sendable, Hashable {
    /// Not started, stopped, or in the background.
    case idle
    /// Opening the socket, or waiting for `ready` and the opening steps.
    case connecting
    /// Live: `ready` received, the thread list re-read, open threads
    /// subscribed.
    case connected
    /// Lost; trying again after `delay` (attempt `attempt`). The outbox
    /// goes over HTTP meanwhile.
    case waiting(attempt: Int, delay: Duration)
    /// Closed with 4409 (a newer socket from this device): not reconnected
    /// until the app next comes to the foreground.
    case replaced
    /// Closed with a code that says not to retry unchanged (4400).
    case refused(closeCode: Int)
    /// The session ended; see ``EngineUpdate/sessionEnded(_:)``.
    case signedOut
}

/// One open thread as the engine holds it, for a screen that starts
/// showing it (``EngineUpdate/threadOpened(_:)``, ``SyncEngine/snapshot(threadID:)``).
public struct ThreadSnapshot: Sendable, Hashable {
    public var threadID: UUIDString
    /// The newest `Thread` (nil for a thread created on this device and not
    /// yet on the server, or one never seen).
    public var thread: NanodeThread?
    /// The events loaded, in `seq` order, without gaps.
    public var events: [Event]
    /// Whether older events exist than the first of `events`
    /// (``SyncEngine/loadOlder(_:)`` fetches them).
    public var hasOlder: Bool
    /// This thread's outbox rows, oldest first.
    public var outbox: [OutboxRow]
    /// The held text of open items.
    public var streaming: [StreamingText]
    public var terminals: [TerminalInfo]
    public var desktop: DesktopInfo?
    /// Its background tasks (see ``NanodeSync/BackgroundTask``).
    public var tasks: [BackgroundTask]
    /// Where its subscription is.
    public var phase: Phase
    /// The last `seq` applied, when known.
    public var lastApplied: Int64?
}

/// The text held for one open item (events.md, guarantee 10): `text` is
/// everything from Unicode scalar `base` on (`base` > 0 when the server's
/// window cut the start off).
public struct StreamingText: Sendable, Hashable {
    public var itemID: String
    public var kind: DeltaKind
    public var text: String
    public var base: Int64

    public init(itemID: String, kind: DeltaKind, text: String, base: Int64) {
        self.itemID = itemID
        self.kind = kind
        self.text = text
        self.base = base
    }
}

extension ThreadState {
    /// A client-local state, never on the wire: a thread created on this
    /// device that the control plane has not acknowledged yet.
    public static let pendingCreate: Self = "client.pending_create"
}
