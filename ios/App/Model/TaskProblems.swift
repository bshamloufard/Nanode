import Foundation
import NanodeClient
import NanodeProto

nonisolated extension TaskProblem {
    /// What a refused or failed task route means to the Tasks sheet
    /// (handoff, section 2.1: 409 `thread_not_active`, 404 `not_found`,
    /// 503 `unavailable`).
    init(_ error: any Error) {
        guard let api = error as? APIError else {
            self = .other("Something went wrong. Try again.")
            return
        }
        if api.isNetwork {
            self = .offline
            return
        }
        switch api.code {
        case .threadNotActive: self = .asleep
        case .notFound: self = .gone
        case .unavailable: self = .unavailable
        default: self = .other(api.message.isEmpty ? api.code.rawValue : api.message)
        }
    }
}

nonisolated extension TaskOutputPage {
    /// One read of a task's log, with the task's state as the answer gives
    /// it. Who stopped it is not in the answer: `stoppedBy` comes from the
    /// thread's task list, when it says.
    init(_ output: TaskOutput, stoppedBy: TaskStoppedBy?) {
        self.init(
            text: output.text, offset: output.offset, nextOffset: output.nextOffset, totalBytes: output.totalBytes,
            status: ThreadMapper.taskStatus(output.state, exitCode: output.exitCode, stoppedBy: stoppedBy))
    }
}
