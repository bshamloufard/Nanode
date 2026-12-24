import Foundation
import NanodeProto


/// A message or a new thread written by the user and not yet acknowledged
/// by the control plane. Written when the user taps send; removed on `ack`
/// (or 202, or 200/201 for a thread); sent again with the same id after any
/// failure that can change.
public struct OutboxRow: Sendable, Hashable, Identifiable {
    public enum Kind: Sendable, Hashable {
        /// `send` / `POST …/messages`.
        case message(NewMessage)
        /// `POST /v1/threads` with the app's id (and maybe a first message).
        case createThread(CreateThreadRequest)
    }

    public enum State: Sendable, Hashable {
        /// Waiting to be sent (or sent again).
        case pending
        /// Sent; waiting for its answer.
        case sending
        /// Refused for a reason that will not change (`invalid_request`,
        /// `payload_too_large`, `thread_not_found`, …). Kept for the
        /// interface: retry or discard.
        case failed(code: ErrorCode, message: String)
    }

    /// The row's key: the message's `client_msg_id` (for a new thread
    /// without a message, a fresh id of its own).
    public var clientMsgID: String
    public var threadID: UUIDString
    public var kind: Kind
    public var createdAt: Timestamp
    public var state: State

    public var id: String { clientMsgID }

    public init(clientMsgID: String, threadID: UUIDString, kind: Kind, createdAt: Timestamp, state: State = .pending) {
        self.clientMsgID = clientMsgID
        self.threadID = threadID
        self.kind = kind
        self.createdAt = createdAt
        self.state = state
    }

    /// The text of the message the row carries, when any.
    public var text: String? {
        switch kind {
        case .message(let m): m.text
        case .createThread(let c): c.message?.text
        }
    }

    public var isCreate: Bool {
        if case .createThread = kind { return true }
        return false
    }

    public var isFailed: Bool {
        if case .failed = state { return true }
        return false
    }
}
