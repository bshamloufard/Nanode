#if DEBUG
import ActivityKit
import Foundation
import NanodeProto
import UIKit

/// `-liveActivity <scene>` puts up the Live Activity and takes it through
/// its states without a server, one news every few seconds
/// (`-liveActivityEvery <seconds>`), so that each change can be watched. It
/// waits for the app to be left, as that is when it is looked at:
/// `run` a whole turn, `steady` one long step, whose news is the same each
/// time, `ends` the ways a turn ends, `threads` several at once,
/// `long` the longest words there are, `shapes` each kind of card into each
/// other kind. `-liveActivityThread <id>` and
/// `-liveActivityApproval <id>` make the first of its threads, and what it
/// asks, real ones, whose buttons do what they say. It comes down at the
/// end of its scene, or when iOS gives the app no more time: one that
/// nothing feeds looks broken. The sample app without `-liveActivity` takes
/// down one left by an app that was stopped.
enum LiveActivityDemo {
    static func runIfRequested() {
        guard let scene = LaunchArgument.value("-liveActivity") else {
            if AppEnvironment.current == .demo { Task { await takeDown() } }
            return
        }
        let every = LaunchArgument.value("-liveActivityEvery").flatMap(Double.init) ?? 4
        Task {
            do { try await play(news(scene), every: every) } catch { print("Live Activity demo:", error) }
        }
    }

    private static func play(_ frames: [[LiveThread]], every: Double) async throws {
        LiveHand.current = nil
        await takeDown()
        let attributes = LiveAttributes(began: .now, key: LiveSeal.makeKey())
        func content(_ n: Int) throws -> ActivityContent<LiveAttributes.ContentState> {
            // A thread told of last is one nothing more is heard of.
            let news = LiveNews(n: Int64(n), at: .now(), threads: frames[n])
            // And no thread at all stands for news this phone cannot open.
            let sealed = frames[n].isEmpty ? Data() : try LiveSeal.seal(news, with: attributes.key)
            return ActivityContent(
                state: .init(sealed: sealed), staleDate: frames[n].first?.title == lost ? .now + every / 2 : nil)
        }
        let activity = try Activity.request(attributes: attributes, content: content(0))
        var background = UIBackgroundTaskIdentifier.invalid
        func finish() async {
            await takeDown()
            UIApplication.shared.endBackgroundTask(background)
        }
        background = UIApplication.shared.beginBackgroundTask { Task { await finish() } }
        for await _ in NotificationCenter.default.notifications(named: UIApplication.willResignActiveNotification).map({
            _ in ()
        }) { break }
        for n in frames.indices.dropFirst() {
            try await Task.sleep(for: .seconds(every))
            await activity.update(try content(n))
        }
        try await Task.sleep(for: .seconds(every))
        await finish()
    }

    @concurrent
    private static func takeDown() async {
        for activity in Activity<LiveAttributes>.activities { await activity.end(nil, dismissalPolicy: .immediate) }
    }

    // MARK: The scenes

    private static let lost = "Nightly build"
    private static let ids: [UUIDString] = [
        LaunchArgument.value("-liveActivityThread").flatMap(UUIDString.init) ?? "5c1f0b0a-64c1-4a0e-9a55-0d6f0a7c1e01",
        "5c1f0b0a-64c1-4a0e-9a55-0d6f0a7c1e02", "5c1f0b0a-64c1-4a0e-9a55-0d6f0a7c1e03",
    ]

    private static func news(_ scene: String) -> [[LiveThread]] {
        let began = Timestamp(Date(timeIntervalSinceNow: -97))
        func thread(_ i: Int = 0, _ title: String = "Fix the promo code total", _ phase: LivePhase = .working)
            -> LiveThread
        {
            LiveThread(id: ids[i], title: title, phase: phase, since: began)
        }
        func with(_ thread: LiveThread, _ change: (inout LiveThread) -> Void) -> LiveThread {
            var thread = thread
            change(&thread)
            return thread
        }
        func call(
            _ tool: String, _ input: [String: JSONValue], _ channel: ToolChannel = .shell, output: String? = nil,
            title: String = ""
        ) -> Item {
            Item(
                id: tool + (input["command"]?.stringValue ?? ""), title: title,
                detail: .toolCall(
                    ToolCall(
                        tool: tool, channel: channel, input: .object(input), status: output == nil ? .running : .ok,
                        output: output.map { ToolOutput(text: $0, truncated: false, totalBytes: Int64($0.utf8.count)) })
                ))
        }
        func over(_ status: TurnStatus, by: AbortReason? = nil, error: ErrorInfo? = nil) -> TurnCompleted {
            TurnCompleted(status: status, error: error, abortedBy: by, durationMs: 305_000)
        }
        let path: JSONValue = "/workspace/shop/src/promo.ts"
        let read = call("read", ["path": path], .files), edit = call("edit", ["path": path], .files)
        let tests = call("bash", ["command": "pnpm test"])
        let passed = call("bash", ["command": "pnpm test"], output: "Tests  38 passed (38)\n")
        let edited = call("edit", ["path": path], .files, output: "ok")
        let readIt = call("read", ["path": path], .files, output: "ok")
        let ask = with(thread(0, "Fix the promo code total", .asking)) {
            $0.until = Timestamp(Date())
            $0.ask = ApprovalRequested(
                approvalID: LaunchArgument.value("-liveActivityApproval").flatMap(UUIDString.init)
                    ?? "5c1f0b0a-64c1-4a0e-9a55-0d6f0a7c1e0a",
                kind: .deploy, summary: "Put it on staging?",
                details: ["command": "pnpm run deploy --env=staging"])
        }
        func done(_ thread: LiveThread, _ end: TurnCompleted) -> LiveThread {
            with(thread) {
                $0.phase = .ended
                $0.end = end
                $0.until = Timestamp(began.date + 305)
            }
        }
        switch scene {
        case "steady":
            return Array(
                repeating: [
                    with(thread()) {
                        $0.last = edited
                        $0.now = tests
                    }
                ], count: 30)
        case "ends":
            let last = with(thread()) { $0.last = passed }
            return [
                [last],
                [
                    with(done(last, over(.completed))) {
                        $0.said = "Total is fixed."
                        $0.pullRequest = ids[1]
                        $0.video = ids[2]
                    }
                ],
                [last],
                [
                    done(
                        last,
                        over(.failed, error: ErrorInfo(code: .modelError, message: "The staging password was refused")))
                ],
                [last],
                [done(last, over(.aborted, by: .user))],
                [
                    with(last) {
                        $0.phase = .waiting
                        $0.task = "GitHub checks"
                    }
                ],
                [with(thread(1, lost)) { $0.last = passed }],
                [with(thread(1, lost)) { $0.last = passed }],
            ]
        case "threads":
            let second = with(thread(1, "Speed up the checkout page")) { $0.now = tests }
            let third = with(thread(2, "Write the release notes")) { $0.now = edit }
            let first = with(thread()) { $0.now = edit }
            let finished = with(done(second, over(.completed))) { $0.said = "Checkout loads in 0.8 s" }
            return [
                [first], [first, second], [with(first) { $0.now = tests }, second, third], [ask, second, third],
                [ask, finished, third], [first, third, finished], [with(first) { $0.now = nil }, third, finished],
            ]
        case "shapes":
            let one = with(thread()) { $0.now = edit }
            let two = [one, with(thread(1, "Speed up the checkout page")) { $0.now = tests }]
            let third = with(thread(2, "Write the release notes")) { $0.now = edit }
            let long = with(done(thread(), over(.completed))) {
                $0.said = "Every price on the checkout page now follows the customer’s currency."
            }
            let asks = with(ask) {
                $0.ask?.details = ["command": "pnpm run deploy --env=staging --region=eu-central-1"]
            }
            return [
                [one], two, two + [third], two, [ask, two[1]], two, [asks, two[1], third], two + [third], [one],
                [ask, two[1]], [one], [long], two, [long], [one], [ask], two, [], [one], [], two,
                [with(done(thread(), over(.aborted, by: .user))) { $0.since = Timestamp(began.date - 7200) }],
                [with(one) { $0.since = Timestamp(began.date - 7200) }],
            ]
        case "long":
            let title = "Make every price on the checkout page follow the customer’s own currency and tax rules"
            let asks = with(ask) {
                $0.title = title
                $0.ask?.summary = "Put the new price breakdown on the staging server now?"
                $0.ask?.details = ["command": "pnpm run deploy --env=staging --region=eu-central-1 --force"]
            }
            let long: JSONValue = "/workspace/shop/src/components/checkout/CurrencyAwarePriceBreakdown.test.tsx"
            let others = [
                with(thread(1, title)) { $0.now = call("edit", ["path": long], .files) },
                with(thread(2, "Write the release notes")) { $0.now = edit },
            ]
            return [
                [
                    with(thread(0, title)) {
                        $0.last = passed
                        $0.now = call("edit", ["path": long], .files)
                    }
                ],
                [asks],
                [
                    with(ask) {
                        $0.title = title;
                        $0.ask?.details = ["command": "pnpm run deploy --env=staging --region=eu-central-1"]
                    }
                ],
                [
                    with(done(with(thread(0, title)) { $0.last = passed }, over(.completed))) {
                        $0.said = "Every price on the checkout page now follows the customer’s currency."
                    }
                ],
                [
                    done(
                        thread(0, title),
                        over(
                            .failed,
                            error: ErrorInfo(
                                code: .modelError,
                                message:
                                    "The model provider refused the request because the account has run out of credit"))
                    )
                ],
                [with(thread(0, title)) { $0.now = tests }] + others,
                [asks] + others,
                [with(thread(0, title)) { $0.now = tests }] + others,
            ]
        default:
            return [
                [thread(0, "Fix the promo code total", .starting)],
                [thread()],
                [with(thread()) { $0.now = read }],
                [with(thread()) { $0.last = readIt }],
                [
                    with(thread()) {
                        $0.last = readIt
                        $0.now = edit
                    }
                ],
                [
                    with(thread()) {
                        $0.last = edited
                        $0.now = tests
                    }
                ],
                [with(thread()) { $0.last = passed }],
                [ask],
                [
                    with(thread()) {
                        $0.last = passed
                        $0.now = call("bash", ["command": "pnpm run deploy --env=staging"])
                    }
                ],
                [
                    with(thread()) {
                        $0.phase = .waiting
                        $0.task = "GitHub checks"
                        $0.last = passed
                    }
                ],
                [
                    with(done(with(thread()) { $0.last = passed }, over(.completed))) {
                        $0.said = "Total is fixed."
                        $0.pullRequest = ids[1]
                        $0.video = ids[2]
                    }
                ],
            ]
        }
    }
}
#endif
