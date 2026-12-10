import Foundation

/// Sample threads for background work: tasks running, a turn waiting on
/// one, every way a task ends, a paused machine, subagents at work and
/// done, a thread that started others and one that was started. Fiction,
/// like the rest of the demo. Each thread's id is a `-demoScene`.
enum SampleBackground {
    static let devTaskID = "task-dev"
    static let e2eTaskID = "task-e2e"
    static let buildTaskID = "task-build"
    /// The agent `-demoScene agent-sheet` opens.
    static let sheetAgentID = "ag-2"

    static func threads() -> [ThreadScreenState] {
        [waiting(), tasks(), agents(), child(), started(), agentsDone(), taskFailed(), tasksAsleep()]
    }

    /// The sidebar row of one of these threads.
    static func row(for t: ThreadScreenState, unread: Bool) -> ThreadRowState? {
        let found: (ThreadGroup, Tone, Bool, String, String?)? = switch t.id {
        case "waiting": (.running, .agent, true, "Waiting for End-to-end tests · 4m", nil)
        case "tasks": (.running, .agent, true, "Reading the bundle report · 2m", nil)
        case "agents": (.running, .agent, true, "3 agents working · 1m", nil)
        case "child": (.running, .agent, true, "Running the renderer's tests · 6m", "Split the billing module out of the monolith")
        case "started": (.earlier, .done, false, "Done · 8m", nil)
        case "agents-done": (.earlier, .done, false, "Done · 1h", nil)
        case "task-failed": (.earlier, .idle, false, "Done · 3h", nil)
        case "tasks-asleep": (.earlier, .idle, false, "Paused · yesterday", nil)
        default: nil
        }
        guard let (group, tone, pulsing, subtitle, origin) = found else { return nil }
        return ThreadRowState(id: t.id, title: t.title, subtitle: subtitle, tone: tone, pulsing: pulsing,
                              unread: unread, group: group, origin: origin)
    }

    private static func ago(_ s: TimeInterval) -> Date { SampleData.ago(s) }

    private static func step(
        _ id: String, _ title: String, _ status: StepStatus = .ok, detail: String? = nil, output: String? = nil,
        duration: String? = nil, exit: Int? = nil, terminal: String? = nil, task: String? = nil
    ) -> StepState {
        StepState(id: id, title: title, status: status, detail: detail, output: output, outputTruncated: false,
                  durationText: duration, exitCode: exit, terminalID: terminal, taskID: task)
    }

    // MARK: Tasks

    static func devServer(activity: [Double] = [0, 0.2, 0, 0, 0.1]) -> TaskRowState {
        TaskRowState(
            id: devTaskID, title: "Dev server", command: "pnpm dev --port 3000", status: .running, notifies: false,
            startedAt: ago(9 * 60 + 12), durationText: nil, outputBytes: 18_240, activity: activity,
            lastLine: "GET /checkout 200 in 41ms", lastOutputAt: ago(8))
    }

    static func e2eRun() -> TaskRowState {
        TaskRowState(
            id: e2eTaskID, title: "End-to-end tests", command: "pnpm test:e2e --workers=4 --reporter=line",
            status: .running, notifies: true, startedAt: ago(4 * 60 + 6), durationText: nil,
            outputBytes: Int64(SampleLog.e2e.utf8.count), activity: [0.3, 0.7, 0.4, 0.9, 0.6],
            lastLine: "✓ 41 cart.spec.ts:88 keeps the cart after sign-in (2.1s)", lastOutputAt: ago(1))
    }

    /// A turn that is only waiting for a task: the orbit, the task's last
    /// line, "Stop waiting".
    static func waiting() -> ThreadScreenState {
        ThreadScreenState(
            id: "waiting",
            title: "Fix the saved-card checkout test",
            tone: .agent,
            machine: MachineState(title: "web-runner", subtitle: "Ubuntu 24.04 · 4 vCPU · 1280×800", status: .agentDriving, detail: "Waiting for the end-to-end tests"),
            power: MachinePowerState(phase: .working, turnOpen: true, shutsDownAfterSecs: 259_200, cost: "$0.38", repo: "northwind/checkout-web"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "The saved-card test fails on main. Fix it and run the whole e2e suite before you say it's done.", isSteer: false, fate: .taken)),
                .reasoning(ReasoningState(id: "r1", text: "The Pay button's label carries the total, which changed with the promo fix. Update the locator, then run everything against a dev server.", streaming: false, durationText: "3s")),
                .steps(StepsState(id: "s1", steps: [
                    step("s1a", "Update the Pay button locator", detail: "edit e2e/checkout.spec.ts", duration: "1.4s"),
                    step("s1b", "Start the dev server", detail: "pnpm dev --port 3000", duration: "0.3s", task: devTaskID),
                    step("s1c", "Start the end-to-end tests", detail: "pnpm test:e2e --workers=4 --reporter=line", duration: "0.2s", task: e2eTaskID),
                ])),
                .agentText(AgentTextState(id: "a1", text: "The locator is fixed. The whole suite is running against a local server now: 64 tests, usually about six minutes. I'll wait for it and report what it finds.", streaming: false)),
            ],
            status: StatusPillState(
                tone: .agent, pulsing: false, text: "Waiting for End-to-end tests", since: ago(5 * 60 + 2),
                action: .stopWaiting, mark: .orbit,
                line: .output("✓ 41 cart.spec.ts:88 keeps the cart after sign-in (2.1s)"), taskID: e2eTaskID),
            pendingApproval: nil, turnOpen: true, connection: .live, isLoadingOlder: false, hasOlder: false,
            tasks: TasksState(running: [devServer(), e2eRun()], ended: [], reach: .live)
        )
    }

    /// The agent at work with two tasks running beside it, one of them a
    /// server that never holds the turn.
    static func tasks() -> ThreadScreenState {
        let build = TaskRowState(
            id: buildTaskID, title: "Bundle analysis for the product page route", command: "ANALYZE=1 pnpm build --filter=web",
            status: .running, notifies: true, startedAt: ago(48), durationText: nil, outputBytes: 6_420,
            activity: [0.8, 0.5, 0.9, 0.2, 0.7], lastLine: "○ Compiling /product/[slug] ...", lastOutputAt: ago(2))
        let install = TaskRowState(
            id: "task-install", title: "Install dependencies", command: "pnpm install --frozen-lockfile",
            status: .finished, notifies: true, startedAt: ago(4 * 60), durationText: "21s", outputBytes: 2_112)
        return ThreadScreenState(
            id: "tasks",
            title: "Speed up the product page",
            tone: .agent,
            machine: MachineState(title: "web-runner", subtitle: "Ubuntu 24.04 · 4 vCPU", status: .agentDriving, detail: "Reading the bundle report"),
            power: MachinePowerState(phase: .working, turnOpen: true, shutsDownAfterSecs: 259_200, cost: "$0.29", repo: "northwind/checkout-web"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "The product page takes four seconds to become interactive on a phone. Find out why and fix what you can.", isSteer: false, fate: .taken)),
                .steps(StepsState(id: "s1", steps: [
                    step("s1a", "Install dependencies", detail: "pnpm install --frozen-lockfile", duration: "0.2s", task: "task-install"),
                ])),
                .taskMoment(TaskMomentState(id: "tm1", taskID: "task-install", title: "Install dependencies", kind: .ended(.finished), durationText: "21s")),
                .agentText(AgentTextState(id: "a1", text: "I'll keep a dev server up to measure against, and build with the analyzer on to see what the page ships.", streaming: false)),
                .steps(StepsState(id: "s2", steps: [
                    step("s2a", "Start the dev server", detail: "pnpm dev --port 3000", duration: "0.3s", task: devTaskID),
                    step("s2b", "Start the bundle analysis", detail: "ANALYZE=1 pnpm build --filter=web", duration: "0.2s", task: buildTaskID),
                    step("s2c", "Measure the page with Lighthouse", .running, detail: "pnpm lighthouse http://localhost:3000/product/aurora-lamp --preset=mobile", output: "Running Lighthouse 3 times…\n  run 1: TTI 4.1s", terminal: "agent"),
                ])),
            ],
            status: StatusPillState(tone: .agent, pulsing: true, text: "Working", since: ago(4 * 60 + 30), action: .stop),
            pendingApproval: nil, turnOpen: true, connection: .live, isLoadingOlder: false, hasOlder: false,
            tasks: TasksState(running: [devServer(), build], ended: [install], reach: .live)
        )
    }

    /// Every way a task ends, in the timeline and in the sheet.
    static func taskFailed() -> ThreadScreenState {
        func ended(_ id: String, _ title: String, _ command: String, _ status: TaskStatus, _ duration: String?, ago seconds: TimeInterval) -> TaskRowState {
            TaskRowState(id: id, title: title, command: command, status: status, notifies: true,
                         startedAt: ago(seconds), durationText: duration, outputBytes: 4_096)
        }
        let rows = [
            ended("t-lost", "Thumbnail backfill", "node scripts/backfill-thumbs.mjs --all", .lost, nil, ago: 3 * 3600),
            ended("t-timeout", "Full image re-encode", "node scripts/reencode.mjs --quality=82", .timedOut, "1h", ago: 2.6 * 3600),
            ended("t-agent", "Preview server", "pnpm preview --port 4173", .stopped(by: .agent), "20m", ago: 2.4 * 3600),
            ended("t-user", "Watch mode for the image worker with a very long title that has to be cut", "pnpm --filter image-worker dev --watch --inspect=0.0.0.0:9229 --max-old-space-size=4096", .stopped(by: .user), "3.2s", ago: 2.2 * 3600),
            ended(e2eTaskID, "Image pipeline tests", "pnpm vitest run packages/images", .failed(exitCode: 1), "3m 43s", ago: 2 * 3600),
            ended("t-ok", "Type check", "pnpm tsc --noEmit", .finished, "5.0s", ago: 1.9 * 3600),
        ]
        func moment(_ row: TaskRowState) -> TimelineEntry {
            .taskMoment(TaskMomentState(id: "tm-\(row.id)", taskID: row.id, title: row.title, kind: .ended(row.status), durationText: row.durationText))
        }
        return ThreadScreenState(
            id: "task-failed",
            title: "Migrate the image pipeline to sharp",
            tone: .idle,
            machine: MachineState(title: "api-runner", subtitle: "Ubuntu 24.04 · 4 vCPU", status: .agentDriving, detail: nil),
            power: MachinePowerState(phase: .running, shutsDownAfterSecs: 259_200, cost: "$1.12", repo: "northwind/api"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "Move image resizing from ImageMagick to sharp and re-encode what we have.", isSteer: false, fate: .taken)),
                .taskMoment(TaskMomentState(id: "tm-start", taskID: "t-lost", title: "Thumbnail backfill", kind: .started, durationText: nil)),
                .agentText(AgentTextState(id: "a1", text: "The worker is ported. The backfill and the re-encode are long, so they run in the background while I fix the tests.", streaming: false)),
                moment(rows[0]),
                .notice(NoticeState(id: "n1", level: .warning, text: "The machine was replaced. Work that was not pushed is restored from the last checkpoint.")),
                moment(rows[1]), moment(rows[2]), moment(rows[3]), moment(rows[4]), moment(rows[5]),
                .agentText(AgentTextState(id: "a2", text: "Types check. The pipeline tests still fail on **two** of the AVIF cases; the output shows which. The backfill was lost with the old machine and has to be started again.", streaming: false)),
                .turnEnd(TurnEndState(id: "e1", outcome: .completed, detail: "1h 12m · $1.04")),
            ],
            status: StatusPillState(tone: .done, pulsing: false, text: "Done", since: nil, action: nil),
            pendingApproval: nil, turnOpen: false, connection: .live, isLoadingOlder: false, hasOlder: false,
            tasks: TasksState(running: [], ended: rows.reversed(), reach: .live)
        )
    }

    /// A paused machine: its tasks are frozen with it.
    static func tasksAsleep() -> ThreadScreenState {
        ThreadScreenState(
            id: "tasks-asleep",
            title: "Storybook for the design tokens",
            tone: .idle,
            machine: MachineState(title: "web-runner", subtitle: "Ubuntu 24.04 · 4 vCPU", status: .paused, detail: nil),
            power: MachinePowerState(phase: .paused, shutsDownAt: SampleData.ahead(60 * 3600), cost: "$0.18", repo: "northwind/checkout-web"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "Set up Storybook for the token package and leave it running so I can look later.", isSteer: false, fate: .taken)),
                .steps(StepsState(id: "s1", steps: [
                    step("s1a", "Add Storybook to the tokens package", detail: "pnpm dlx storybook@latest init --package-manager pnpm", duration: "38s", exit: 0, terminal: "agent"),
                    step("s1b", "Start Storybook", detail: "pnpm storybook --port 6006 --no-open", duration: "0.3s", task: "t-story"),
                ])),
                .agentText(AgentTextState(id: "a1", text: "Storybook is set up and running on port 6006. It stays up while the machine does.", streaming: false)),
                .turnEnd(TurnEndState(id: "e1", outcome: .completed, detail: "1m 31s · $0.16")),
                .quiet(QuietState(id: "q1", text: "Machine paused", mono: false)),
            ],
            status: StatusPillState(tone: .idle, pulsing: false, text: "Paused", since: nil, action: nil),
            pendingApproval: nil, turnOpen: false, connection: .live, isLoadingOlder: false, hasOlder: false,
            tasks: TasksState(
                running: [TaskRowState(id: "t-story", title: "Storybook", command: "pnpm storybook --port 6006 --no-open",
                                       status: .running, notifies: false, startedAt: ago(26 * 3600), durationText: nil,
                                       outputBytes: 9_800)],
                ended: [], reach: .asleep)
        )
    }

    // MARK: Subagents

    /// Three subagents at work in one turn; the demo moves them along.
    static func agents() -> ThreadScreenState {
        let card = AgentsState(id: "ag", agents: [
            AgentState(
                id: "ag-1", title: "Map every place the cart total is computed", forked: false, status: .ok,
                prompt: "Find every function that computes or rounds the cart total, in the web app and the API. List file, function and how it rounds.",
                steps: [
                    step("ag1-a", "Search for total calculations", detail: "rg -n \"total\" --type ts src packages", duration: "0.8s", exit: 0),
                    step("ag1-b", "Read the cart reducer", detail: "read src/cart/reducer.ts", duration: "0.3s"),
                    step("ag1-c", "Read the API's order builder", detail: "read api/src/orders/build.ts", duration: "0.3s"),
                    step("ag1-d", "Read the tax helper", detail: "read packages/money/src/tax.ts", duration: "0.2s"),
                ],
                result: "Four places compute the total: the cart reducer, the order builder, the receipt email and the promo preview. Only the order builder rounds per line; the others round the sum.",
                startedAt: ago(74), durationText: "38s"),
            AgentState(
                id: "ag-2", title: "Reproduce the one-cent difference with a failing test and narrow it down to a single cart", forked: true, status: .running,
                prompt: "Using what we know about the promo fix, write a failing test that shows the web total and the API total differing by one cent. Narrow it to the smallest cart that shows it.",
                steps: [
                    step("ag2-a", "Read the promo fix", detail: "git show 9b07d3f --stat", duration: "0.4s", exit: 0),
                    step("ag2-b", "Write a property test", detail: "edit packages/money/test/total.prop.test.ts", duration: "2.2s"),
                    step("ag2-c", "Run it", .error, detail: "pnpm vitest run packages/money/test/total.prop.test.ts", output: " ✘ totals agree for any cart\n   Counterexample: [{price: 3335, qty: 3, promo: 0.15}]\n   web 8504  api 8505", duration: "6.1s", exit: 1),
                    step("ag2-d", "Shrink the counterexample", .running, detail: "pnpm vitest run packages/money/test/total.prop.test.ts --seed 1841"),
                ],
                result: nil, startedAt: ago(74), durationText: nil),
            AgentState(
                id: "ag-3", title: "Check how refunds round", forked: false, status: .running,
                prompt: "Read the refund path in the API and say whether it rounds per line or on the sum.",
                steps: [], result: nil, startedAt: ago(74), durationText: nil),
        ])
        return ThreadScreenState(
            id: "agents",
            title: "Totals differ by one cent",
            tone: .agent,
            machine: MachineState(title: "api-runner", subtitle: "Ubuntu 24.04 · 4 vCPU", status: .agentDriving, detail: "Three agents are looking into it"),
            power: MachinePowerState(phase: .working, turnOpen: true, shutsDownAfterSecs: 259_200, cost: "$0.44", repo: "northwind/api"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "Support says the total in the app and on the receipt sometimes differ by a cent. Find out why.", isSteer: false, fate: .taken)),
                .reasoning(ReasoningState(id: "r1", text: "Rounding in more than one place. Split it: one maps where totals are computed, one reproduces it from what we already know, one checks refunds.", streaming: false, durationText: "5s")),
                .agentText(AgentTextState(id: "a1", text: "This smells like rounding done in two different orders. I'm looking at it from three sides at once.", streaming: false)),
                .agents(card),
            ],
            status: StatusPillState(tone: .agent, pulsing: true, text: "Working", since: ago(82), action: .stop),
            pendingApproval: nil, turnOpen: true, connection: .live, isLoadingOlder: false, hasOlder: false
        )
    }

    /// A finished fan-out: done, a fork done, a failure, one interrupted.
    static func agentsDone() -> ThreadScreenState {
        func calls(_ prefix: String, _ statuses: [StepStatus]) -> [StepState] {
            statuses.enumerated().map { i, status in
                step("\(prefix)-\(i)", "Step \(i + 1)", status, detail: "read src/file-\(i).ts", duration: "0.4s")
            }
        }
        let card = AgentsState(id: "agd", agents: [
            AgentState(id: "agd-1", title: "Audit the auth module", forked: false, status: .ok, prompt: "Audit src/auth for unchecked input.",
                       steps: calls("d1", Array(repeating: .ok, count: 9)),
                       result: "No unchecked input reaches a query. Two handlers trust `x-forwarded-for` without a proxy allowlist.",
                       startedAt: ago(3700), durationText: "41s"),
            AgentState(id: "agd-2", title: "Audit the billing module", forked: true, status: .ok, prompt: "Audit src/billing the same way.",
                       steps: calls("d2", Array(repeating: .ok, count: 41)),
                       result: "Clean. Every amount goes through `Money.parse`.",
                       startedAt: ago(3700), durationText: "1m 12s"),
            AgentState(id: "agd-3", title: "Audit the webhooks module", forked: false, status: .error, prompt: "Audit src/webhooks the same way.",
                       steps: calls("d3", [.ok, .ok, .error, .ok, .error]),
                       result: "It ran out of steps before it finished (30 of 30).",
                       startedAt: ago(3700), durationText: "2m 4s"),
            AgentState(id: "agd-4", title: "Audit the admin routes", forked: false, status: .interrupted, prompt: "Audit src/admin the same way.",
                       steps: calls("d4", [.ok, .ok, .interrupted]), result: nil, startedAt: ago(3700), durationText: nil),
        ])
        return ThreadScreenState(
            id: "agents-done",
            title: "Security pass before the audit",
            tone: .done,
            machine: MachineState(title: "api-runner", subtitle: "Ubuntu 24.04 · 4 vCPU", status: .agentDriving, detail: nil),
            power: MachinePowerState(phase: .running, shutsDownAfterSecs: 259_200, cost: "$0.83", repo: "northwind/api"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "Go through auth, billing, webhooks and admin for unchecked input before the audit next week.", isSteer: false, fate: .taken)),
                .agents(card),
                .agentText(AgentTextState(id: "a1", text: "Auth and billing are clean apart from one thing: two auth handlers trust `x-forwarded-for`. The webhooks pass ran out of steps and the admin pass was cut short when you sent your message, so those two still need doing.", streaming: false)),
                .turnEnd(TurnEndState(id: "e1", outcome: .completed, detail: "2m 31s · $0.71")),
            ],
            status: StatusPillState(tone: .done, pulsing: false, text: "Done", since: nil, action: nil),
            pendingApproval: nil, turnOpen: false, connection: .live, isLoadingOlder: false, hasOlder: false
        )
    }

    // MARK: Threads an agent started

    static let childTitle = "Extract the invoice PDF renderer"

    /// A thread whose agent started two others: one still there, one deleted.
    static func started() -> ThreadScreenState {
        let childRow = row(for: child(), unread: false)
        return ThreadScreenState(
            id: "started",
            title: "Split the billing module out of the monolith",
            tone: .done,
            machine: MachineState(title: "api-runner", subtitle: "Ubuntu 24.04 · 4 vCPU", status: .agentDriving, detail: nil),
            power: MachinePowerState(phase: .running, shutsDownAfterSecs: 259_200, cost: "$0.52", repo: "northwind/api"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "Plan how to split billing out of the monolith, and start on whatever can be done separately.", isSteer: false, fate: .taken)),
                .agentText(AgentTextState(id: "a1", text: "The plan is in `docs/billing-split.md`. Two pieces don't depend on the rest, so I've started a thread for each. They have their own machines and carry on by themselves; I'm not waiting for them.", streaming: false)),
                .startedThread(StartedThreadState(id: "st1", threadID: "child", title: childTitle, row: childRow.map { var r = $0; r.origin = nil; return r })),
                .startedThread(StartedThreadState(id: "st2", threadID: "gone", title: "Move the dunning emails to the new templates", row: nil)),
                .turnEnd(TurnEndState(id: "e1", outcome: .completed, detail: "3m 2s · $0.47")),
            ],
            status: StatusPillState(tone: .done, pulsing: false, text: "Done", since: nil, action: nil),
            pendingApproval: nil, turnOpen: false, connection: .live, isLoadingOlder: false, hasOlder: false
        )
    }

    /// A thread another thread's agent started: its first input says so,
    /// and the chip under the header leads back.
    static func child() -> ThreadScreenState {
        ThreadScreenState(
            id: "child",
            title: childTitle,
            tone: .agent,
            machine: MachineState(title: "api-runner-2", subtitle: "Ubuntu 24.04 · 4 vCPU", status: .agentDriving, detail: "Running the renderer's tests"),
            power: MachinePowerState(phase: .working, turnOpen: true, shutsDownAfterSecs: 259_200, cost: "$0.19", repo: "northwind/api"),
            entries: [
                .trigger(TriggerState(
                    id: "t1", source: "Thread", summary: "Started by the agent in another thread",
                    prompt: "Extract the invoice PDF renderer from src/billing/invoice into packages/invoice-pdf.\n\nKeep its public function `renderInvoice(invoice)` as it is. Move its tests with it. Do not change how invoices are numbered. Open a draft PR when the tests pass.",
                    runURL: nil, fate: .taken)),
                .reasoning(ReasoningState(id: "r1", text: "The renderer imports two helpers from billing; they move with it or get injected.", streaming: false, durationText: "4s")),
                .steps(StepsState(id: "s1", steps: [
                    step("s1a", "Read the renderer and what it imports", detail: "read src/billing/invoice/render.ts", duration: "0.5s"),
                    step("s1b", "Create packages/invoice-pdf", detail: "mkdir -p packages/invoice-pdf/src && git mv src/billing/invoice/render.ts packages/invoice-pdf/src/", duration: "0.4s", exit: 0, terminal: "agent"),
                    step("s1c", "Run the renderer's tests", .running, detail: "pnpm vitest run packages/invoice-pdf", terminal: "agent"),
                ])),
            ],
            status: StatusPillState(tone: .agent, pulsing: true, text: "Working", since: ago(6 * 60 + 10), action: .stop),
            pendingApproval: nil, turnOpen: true, connection: .live, isLoadingOlder: false, hasOlder: false,
            origin: ThreadOriginState(threadID: "started", title: "Split the billing module out of the monolith", tone: .done, pulsing: false)
        )
    }
}

/// A test run's output, as a terminal would get it: colours, a progress
/// line that rewrites itself, a long head so there is something earlier to
/// load.
enum SampleLog {
    private static let esc = "\u{1B}["

    static let specs = ["cart", "checkout", "promo", "receipt", "account", "search", "wishlist", "address"]
    static let cases = [
        "adds an item to the cart", "keeps the cart after sign-in", "applies a promo code", "pays with a saved card",
        "shows the receipt", "updates the quantity", "removes an item", "validates the address",
    ]

    static func passed(_ n: Int) -> String {
        let spec = specs[n % specs.count], name = cases[(n * 3) % cases.count]
        let seconds = String(format: "%.1f", 0.6 + Double((n * 37) % 40) / 10)
        return "  \(esc)32m✓\(esc)0m \(esc)2m\(n)\(esc)0m \(spec).spec.ts:\(12 + (n * 7) % 180) \(name) \(esc)2m(\(seconds)s)\(esc)0m\n"
    }

    static func plain(_ n: Int) -> String {
        let spec = specs[n % specs.count], name = cases[(n * 3) % cases.count]
        return "✓ \(n) \(spec).spec.ts:\(12 + (n * 7) % 180) \(name) (\(String(format: "%.1f", 0.6 + Double((n * 37) % 40) / 10))s)"
    }

    /// What the run had printed when the demo opens: a server's chatter
    /// long enough to be cut, then the tests so far.
    static let e2e: String = {
        var out = "\(esc)2m$ pnpm test:e2e --workers=4 --reporter=line\(esc)0m\n\n"
        out += "\(esc)1mRunning 64 tests using 4 workers\(esc)0m\n"
        for i in 0..<1400 {
            out += "\(esc)2m[web] GET /api/cart?session=\(String(i * 7919, radix: 16)) 200 in \(8 + i % 40)ms\(esc)0m\n"
        }
        out += "\(esc)33m⚠\(esc)0m  [web] Slow response: POST /api/checkout/intent took 1.9s\n"
        for n in 1...40 { out += passed(n) }
        out += "  \(esc)31m✘\(esc)0m \(esc)2m12\(esc)0m checkout.spec.ts:58 pays with a saved card \(esc)2m(12.0s)\(esc)0m\n"
        out += "    \(esc)31mError:\(esc)0m Timed out 10000ms waiting for expect(locator).toBeVisible()\n"
        out += "    Locator: getByRole('button', { name: 'Pay $75.60' })\n"
        return out
    }()
}
