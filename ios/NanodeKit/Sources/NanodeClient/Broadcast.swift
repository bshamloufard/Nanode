import Foundation
import Synchronization

/// One value sent to any number of `AsyncStream`s. Each call to
/// ``stream()`` makes a new subscriber that receives everything yielded
/// after it subscribed, in order, unbounded (an update is never dropped: a
/// dropped `eventsAppended` would be a hole in what the interface shows).
/// A subscriber leaves by ending its iteration (or cancelling its task).
final class Broadcaster<Element: Sendable>: Sendable {
    private struct State {
        var subscribers: [UInt64: AsyncStream<Element>.Continuation] = [:]
        var next: UInt64 = 0
        var finished = false
    }

    private let state = Mutex(State())

    init() {}

    func stream() -> AsyncStream<Element> {
        let (stream, continuation) = AsyncStream.makeStream(of: Element.self, bufferingPolicy: .unbounded)
        let id: UInt64? = state.withLock { state in
            guard !state.finished else { return nil }
            let id = state.next
            state.next += 1
            state.subscribers[id] = continuation
            return id
        }
        guard let id else {
            continuation.finish()
            return stream
        }
        continuation.onTermination = { [weak self] _ in
            self?.state.withLock { _ = $0.subscribers.removeValue(forKey: id) }
        }
        return stream
    }

    func yield(_ value: Element) {
        let all = state.withLock { Array($0.subscribers.values) }
        for continuation in all { continuation.yield(value) }
    }

    var subscriberCount: Int { state.withLock { $0.subscribers.count } }

    func finish() {
        let all = state.withLock { state in
            state.finished = true
            defer { state.subscribers.removeAll() }
            return Array(state.subscribers.values)
        }
        for continuation in all { continuation.finish() }
    }
}
