import Foundation
import NanodeClient
import NanodeProto
import Synchronization
import Testing

/// Asking for the machine's live view. An account has six a minute, and a
/// view too many can take the page from the one that is shown.
@MainActor
@Suite struct MachineControllerTests {
    private static let threadID: UUIDString = "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01"

    private func thread(_ state: ThreadState = .active) -> NanodeThread {
        let now = Timestamp(Date())
        return NanodeThread(
            id: Self.threadID, title: "t", model: "m", state: state, rev: 1, lastSeq: 0, lastReadSeq: 0,
            lastActivityAt: now, createdAt: now)
    }

    private func controller(_ server: LiveViewServer) async throws -> MachineController {
        let config = ServerConfig(
            nanodeURL: URL(string: "http://nanode.test")!, supabaseURL: URL(string: "http://supabase.test")!,
            publishableKey: "pk-test")
        let auth = AuthSession(config: config, keychain: SignedIn(), http: server)
        try await auth.restore()
        let controller = MachineController(defaults: UserDefaults(suiteName: "MachineControllerTests")!)
        controller.attach(api: APIClient(config: config, auth: auth, http: server))
        return controller
    }

    private func update(
        _ controller: MachineController, _ thread: NanodeThread, heldBy: ControlHolder? = nil,
        connection: ConnectionStatus = .live
    ) {
        controller.update(
            threadID: thread.id, thread: thread, desktop: heldBy.map { DesktopInfo(running: true, control: $0) },
            connection: connection)
    }

    @Test func aRetryInFlightIsTheOnlyRequest() async throws {
        let server = LiveViewServer()
        // One ask of the controller's: the client itself tries three times.
        server.refusals.withLock { $0 = 3 }
        let controller = try await controller(server)
        update(controller, thread())
        controller.setVisible(true)
        try await eventually("the retry is on its way") { server.held == 1 }
        // Anything about the thread may change meanwhile.
        update(controller, thread())
        server.release()
        try await eventually("the page shows") { showsPage(controller) }
        #expect(server.asked == 4)
        controller.leave()
    }

    @Test func aRetryWaitsForTheConnectionAndTheMachine() async throws {
        for (away, connection) in [(ThreadState.active, ConnectionStatus.offline), (.warm, .live)] {
            let server = LiveViewServer()
            server.refusals.withLock { $0 = 3 }
            let controller = try await controller(server)
            update(controller, thread())
            controller.setVisible(true)
            // Refused by the time it is told.
            update(controller, thread(away), connection: connection)
            #expect(controller.state.phase == (away == .active ? .loading : .asleep))
            try await eventually("the refusals") { server.asked == 3 }
            server.release()
            #expect(!showsPage(controller))
            update(controller, thread())
            try await eventually("the page shows") { showsPage(controller) }
            #expect(server.asked == 4)
            controller.leave()
        }
    }

    @Test func handingBackIsNeverControlFromElsewhere() async throws {
        let server = LiveViewServer()
        server.release()
        let controller = try await controller(server)
        update(controller, thread(), heldBy: .agent)
        controller.setVisible(true)
        try await eventually("the page shows") { showsPage(controller) }
        var seen: [Bool] = []
        controller.onChange = { seen.append($0.controlFromElsewhere) }
        controller.takeControl()
        update(controller, thread(), heldBy: .user)
        #expect(controller.state.userInControl)
        controller.handBack()
        #expect(!controller.state.userInControl)
        // The thread may change before the backend says who has it.
        update(controller, thread(), heldBy: .user)
        update(controller, thread(), heldBy: .agent)
        #expect(!controller.state.controlPending && !seen.isEmpty && !seen.contains(true))
        // Control that is then taken on another device is.
        update(controller, thread(), heldBy: .user)
        #expect(controller.state.controlFromElsewhere)
        controller.leave()
    }

    private func showsPage(_ controller: MachineController) -> Bool {
        if case .showing = controller.state.phase { true } else { false }
    }
}

/// A control plane that only hands out live views: it refuses the first
/// ones as too many, and holds the rest until they are released.
private final class LiveViewServer: HTTPTransport {
    let refusals = Mutex(0)
    private let state = Mutex((asked: 0, held: [CheckedContinuation<Void, Never>](), isOpen: false))

    var asked: Int { state.withLock { $0.asked } }
    var held: Int { state.withLock { $0.held.count } }

    func release() {
        let held = state.withLock { state in
            defer { (state.held, state.isOpen) = ([], true) }
            return state.held
        }
        for one in held { one.resume() }
    }

    func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        let url = request.url!
        func answer(_ status: Int, _ body: String, _ headers: [String: String] = [:]) -> (Data, HTTPURLResponse) {
            (Data(body.utf8), HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: headers)!)
        }
        guard url.path.hasSuffix("/desktop/live-view") else { return answer(202, "{}") }
        state.withLock { $0.asked += 1 }
        let isRefused = refusals.withLock { left in
            defer { left = max(0, left - 1) }
            return left > 0
        }
        if isRefused {
            return answer(429, #"{"error":{"code":"rate_limited","message":"Too many."}}"#, ["Retry-After": "0"])
        }
        await withCheckedContinuation { one in
            let goesOn = state.withLock { state in
                if !state.isOpen { state.held.append(one) }
                return state.isOpen
            }
            if goesOn { one.resume() }
        }
        return answer(
            200,
            #"{"url":"https://view.test/nanode-dummy-view","kind":"novnc_page","expires_at":"2099-01-01T00:00:00Z"}"#)
    }
}

/// A session that is there already.
private struct SignedIn: KeychainStore {
    func read(_ account: String) -> Data? {
        Data(
            #"""
            {"access_token":"nanode-dummy-access","refresh_token":"nanode-dummy-refresh","expires_at":4070908800,
             "user_id":"0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f02","email":"someone@nanode.test"}
            """#.utf8)
    }
    func write(_ account: String, _ data: Data) {}
    func delete(_ account: String) {}
}
