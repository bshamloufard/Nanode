import Foundation

/// Sample threads covering every timeline entry kind, every thread status and
/// every approval state. Fiction: the names, repositories and numbers are
/// made up for the demo.
enum SampleData {
    static let account = "you@northwind.dev"
    static let server = "https://nanode.northwind.dev"

    static let repos: [RepoChoice] = [
        RepoChoice(owner: "northwind", name: "checkout-web", defaultBranch: "main"),
        RepoChoice(owner: "northwind", name: "api", defaultBranch: "main"),
        RepoChoice(owner: "northwind", name: "infra", defaultBranch: "trunk"),
        RepoChoice(owner: "acme", name: "web", defaultBranch: "main"),
    ]

    /// The server's catalog (`crates/nanode-control/src/models.rs`).
    static let models: [ModelChoice] = {
        let efforts = ["low", "medium", "high", "xhigh", "max"]
        return [
            ModelChoice(id: "claude-opus-5-5", name: "Opus 5.5", description: "For complex work and everyday tasks",
                        efforts: efforts, defaultEffort: "medium"),
            ModelChoice(id: "claude-fable-5-2", name: "Fable 5.2", description: "For your toughest challenges",
                        efforts: efforts, defaultEffort: "high"),
            ModelChoice(id: "claude-sonnet-5-5", name: "Sonnet 5.5", description: "Most efficient for simpler tasks",
                        efforts: efforts, defaultEffort: "high"),
            ModelChoice(id: "claude-haiku-5-5", name: "Haiku 5.5", description: "Fastest for quick tasks",
                        efforts: efforts, defaultEffort: "medium"),
        ]
    }()

    /// What a sample thread's next turn runs on.
    static func model(_ id: String? = nil, effort: String? = nil) -> ThreadModelState {
        ThreadModelState(models: models, current: models.first { $0.id == id } ?? models[0], effort: effort)
    }

    static func ago(_ seconds: TimeInterval) -> Date { Date.now.addingTimeInterval(-seconds) }
    static func ahead(_ seconds: TimeInterval) -> Date { Date.now.addingTimeInterval(seconds) }

    // MARK: Threads

    /// The sidebar order (newest activity first) and each thread's content.
    static func threads() -> [ThreadScreenState] {
        [stripe(), nightly(), node22(), receipts(), playwright(), rateLimit(), review482(), ciMondays()]
            + SampleBackground.threads()
    }

    /// Row metadata the sidebar shows for each sample thread.
    static func row(for t: ThreadScreenState, unread: Bool) -> ThreadRowState {
        if let row = SampleBackground.row(for: t, unread: unread) { return row }
        let (group, mark, subtitle): (ThreadGroup, StatusMarkState, String) = {
            switch t.id {
            case "stripe": (.needsYou, .ask, "Asks to run a migration · 18m")
            case "nightly": (.needsYou, .fail, "Failed: the machine stopped responding · 1h")
            case "node22": (.running, .work, "Running the test suite · 12m")
            case "receipts": (.running, .boot, "Starting…")
            case "playwright": (.running, .boot, "Waiting for a machine · 3m")
            case "ratelimit": (.earlier, .rest, "PR #489 open · 2h")
            case "review482": (.earlier, .rest, "Stopped by you · yesterday")
            default: (.earlier, .rest, "Answered · Mon")
            }
        }()
        return ThreadRowState(id: t.id, title: t.title, subtitle: subtitle, mark: mark, unread: unread, group: group)
    }

    static let unreadIDs: Set<String> = ["stripe", "nightly", "ratelimit"]

    // MARK: Needs you: a pending approval the agent asked for (not enforced)

    static func stripe() -> ThreadScreenState {
        let approval = ApprovalState(
            id: "ap-stripe-1",
            kind: .other,
            summary: "Run the backfill migration on staging?",
            details: [
                ApprovalDetail(label: "Command", value: "pnpm db:migrate --env=staging", mono: true),
                ApprovalDetail(label: "Rows", value: "about 18,000 webhook events", mono: false),
                ApprovalDetail(label: "Reversible", value: "yes, with the down migration", mono: false),
            ],
            resolution: .pending,
            enforced: false
        )
        return ThreadScreenState(
            id: "stripe",
            title: "Stripe webhook retries",
            tone: .user,
            machine: MachineState(title: "api-runner", subtitle: "Ubuntu 24.04 · 4 vCPU", status: .agentDriving, detail: "Waiting for your decision on the migration"),
            power: MachinePowerState(phase: .running, turnOpen: true, shutsDownAfterSecs: 259_200, cost: "$0.90", repo: "northwind/api"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "Webhook deliveries that fail more than 3 times are dropped. Make retries back off exponentially and backfill the ones we lost last week.", isSteer: false, fate: .taken)),
                .reasoning(ReasoningState(id: "r1", text: "The retry count lives in the `webhook_events` table; the worker reads `attempts` but never sets `next_attempt_at`. A backfill needs the dropped rows, which are still there with `status = 'dropped'`.", streaming: false, durationText: "6s")),
                .agentText(AgentTextState(id: "a1", text: """
                Here's what I found:

                - The worker in `src/webhooks/worker.ts` retries **immediately**, three times, then marks the event `dropped`.
                - Last week **18,112** events were dropped, all still in the table.

                I changed the worker to back off: 30 s, 2 min, 10 min, 1 h, 6 h. The migration adds `next_attempt_at` and requeues the dropped events.

                ```sql
                ALTER TABLE webhook_events ADD COLUMN next_attempt_at timestamptz;
                UPDATE webhook_events SET status = 'pending', next_attempt_at = now()
                 WHERE status = 'dropped' AND created_at > now() - interval '7 days';
                ```

                Details on the retry schedule are in [Stripe's docs](https://docs.stripe.com/webhooks#retries).
                """, streaming: false)),
                .steps(StepsState(id: "s1", steps: [
                    StepState(id: "s1a", title: "Read the webhook worker", status: .ok, detail: "read src/webhooks/worker.ts", output: nil, outputTruncated: false, durationText: "0.4s", exitCode: nil, terminalID: nil),
                    StepState(id: "s1b", title: "Count dropped events", status: .ok, detail: "psql $STAGING_URL -c \"select count(*) from webhook_events where status = 'dropped'\"", output: " count\n-------\n 18112\n(1 row)", outputTruncated: false, durationText: "1.1s", exitCode: 0, terminalID: "agent"),
                    StepState(id: "s1c", title: "Run the worker's tests", status: .ok, detail: "pnpm vitest run src/webhooks", output: " ✓ worker.test.ts (14 tests) 812ms\n Test Files  1 passed (1)\n      Tests  14 passed (14)", outputTruncated: false, durationText: "6.8s", exitCode: 0, terminalID: "agent"),
                ])),
                .approval(approval),
            ],
            status: ThreadStatusState(tone: .user, mark: .ask, text: "Needs your decision", since: nil),
            pendingApproval: approval,
            turnOpen: true,
            connection: .live,
            isLoadingOlder: false,
            hasOlder: false
        )
    }

    // MARK: Needs you: failed (red), with a CI trigger

    static func nightly() -> ThreadScreenState {
        ThreadScreenState(
            id: "nightly",
            title: "Nightly e2e on main",
            tone: .failed,
            machine: MachineState(title: "e2e-runner", subtitle: "Ubuntu 24.04 · 8 vCPU", status: .failed, detail: "The machine stopped responding"),
            power: MachinePowerState(phase: .failed, cost: "$0.21", repo: "northwind/checkout-web"),
            entries: [
                .quiet(QuietState(id: "q1", text: "Woke for a CI failure", mono: false)),
                .trigger(TriggerState(
                    id: "t1",
                    source: "CI",
                    summary: "CI failed: e2e on main",
                    prompt: """
                    The workflow "e2e" failed on main at 9b07d3f.
                    ----- log (last 40 lines) -----
                      ✘ checkout.spec.ts:58 pays with saved card (12.0s)
                        Error: Timed out 10000ms waiting for expect(locator).toBeVisible()
                        Locator: getByRole('button', { name: 'Pay $75.60' })
                      1 failed · 63 passed (2m 41s)
                    ----- end of log -----
                    """,
                    runURL: URL(string: "https://github.com/northwind/checkout-web/actions/runs/1234567"),
                    fate: .taken
                )),
                .reasoning(ReasoningState(id: "r1", text: "The Pay button's label includes the total, which changed with the promo fix. The test still looks for the old label.", streaming: false, durationText: "3s")),
                .steps(StepsState(id: "s1", steps: [
                    StepState(id: "s1a", title: "Reproduce the failing spec", status: .error, detail: "pnpm test:e2e checkout.spec.ts:58", output: "  ✘ checkout.spec.ts:58 pays with saved card (12.0s)\n    Error: Timed out 10000ms waiting for expect(locator).toBeVisible()\n  1 failed (14s)", outputTruncated: true, durationText: "14s", exitCode: 1, terminalID: "agent"),
                    StepState(id: "s1b", title: "Update the button locator", status: .interrupted, detail: "edit e2e/checkout.spec.ts", output: nil, outputTruncated: false, durationText: nil, exitCode: nil, terminalID: nil),
                ])),
                .notice(NoticeState(id: "n1", level: .error, text: "The machine stopped responding while the agent was working.")),
                .turnEnd(TurnEndState(id: "e1", outcome: .failed(message: "The machine was lost (sandbox_lost). Send a message to try again on a new machine."), detail: nil)),
            ],
            status: ThreadStatusState(tone: .failed, mark: .fail, text: "Failed", since: nil),
            pendingApproval: nil,
            turnOpen: false,
            connection: .live,
            isLoadingOlder: false,
            hasOlder: false
        )
    }

    // MARK: Running: working, with a steer and a queued message

    static func node22() -> ThreadScreenState {
        ThreadScreenState(
            id: "node22",
            title: "Upgrade to Node 22",
            tone: .agent,
            machine: MachineState(title: "api-runner", subtitle: "Ubuntu 24.04 · 4 vCPU · 1280×800", status: .agentDriving, detail: "Running the test suite"),
            power: MachinePowerState(phase: .working, turnOpen: true, shutsDownAfterSecs: 259_200, cost: "$0.62", repo: "northwind/api"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "Upgrade the API to Node 22 and fix whatever breaks.", isSteer: false, fate: .taken)),
                .reasoning(ReasoningState(id: "r1", text: "Check .nvmrc, the Dockerfile, CI's setup-node and engines in package.json. Then run the suite.", streaming: false, durationText: "2s")),
                .agentText(AgentTextState(id: "a1", text: "Node is pinned in four places. I'll bump them together, then run the suite and fix what fails.", streaming: false)),
                .steps(StepsState(id: "s1", steps: [
                    StepState(id: "s1a", title: "Bump Node in .nvmrc, Dockerfile and CI", status: .ok, detail: "edit .nvmrc Dockerfile .github/workflows/ci.yml package.json", output: nil, outputTruncated: false, durationText: "2.1s", exitCode: nil, terminalID: nil),
                    StepState(id: "s1b", title: "Install dependencies", status: .ok, detail: "pnpm install --frozen-lockfile", output: "Packages: +1204\nDone in 21.4s", outputTruncated: false, durationText: "22s", exitCode: 0, terminalID: "agent"),
                    StepState(id: "s1c", title: "Run the test suite", status: .running, detail: "pnpm test", output: " ✓ auth/session.test.ts (22)\n ✓ billing/invoice.test.ts (31)\n ⠋ webhooks/worker.test.ts", outputTruncated: true, durationText: nil, exitCode: nil, terminalID: "agent"),
                ])),
                .userMessage(UserMessageState(id: "m2", text: "Skip the flaky billing snapshot tests for now.", isSteer: true, fate: .taken)),
                .userMessage(UserMessageState(id: "m3", text: "When you're done, open a draft PR.", isSteer: false, fate: .waiting)),
            ],
            status: ThreadStatusState(tone: .agent, mark: .work, text: "Working", since: ago(12 * 60 + 4)),
            pendingApproval: nil,
            turnOpen: true,
            connection: .live,
            isLoadingOlder: false,
            hasOlder: true
        )
    }

    // MARK: Running: waking, a message waiting for the wake

    static func receipts() -> ThreadScreenState {
        ThreadScreenState(
            id: "receipts",
            title: "Dark mode for receipts",
            tone: .agent,
            machine: MachineState(title: "web-runner", subtitle: "Ubuntu 24.04 · 4 vCPU", status: .starting, detail: "Restoring the workspace"),
            power: MachinePowerState(phase: .starting, shutsDownAfterSecs: 259_200, cost: "$0.31", repo: "northwind/checkout-web"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "Add a dark theme to the emailed receipts.", isSteer: false, fate: .taken)),
                .agentText(AgentTextState(id: "a1", text: "Done: receipts follow `prefers-color-scheme`, with a forced-light fallback for clients that ignore it.", streaming: false)),
                .turnEnd(TurnEndState(id: "e1", outcome: .completed, detail: "1m 48s · $0.22")),
                .quiet(QuietState(id: "q1", text: "Machine paused", mono: false)),
                .userMessage(UserMessageState(id: "m2", text: "Gmail on Android inverts the logo. Can you check?", isSteer: false, fate: .waitingForWake)),
                .quiet(QuietState(id: "q2", text: "Starting the machine for your message", mono: false)),
            ],
            status: ThreadStatusState(tone: .agent, mark: .boot, text: "Starting…", since: nil),
            pendingApproval: nil,
            turnOpen: false,
            connection: .live,
            isLoadingOlder: false,
            hasOlder: false
        )
    }

    // MARK: Running: waiting for a free machine (waiting, not failure)

    static func playwright() -> ThreadScreenState {
        ThreadScreenState(
            id: "playwright",
            title: "Bump Playwright to 1.50",
            tone: .agent,
            machine: MachineState(title: "Machine", subtitle: "Not started yet", status: .waitingForMachine, detail: "Starts by itself when one is free"),
            power: MachinePowerState(phase: .waitingForMachine, cost: "$0.00", repo: "northwind/checkout-web"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "Bump Playwright to 1.50 and update the snapshots.", isSteer: false, fate: .waiting)),
                .notice(NoticeState(id: "n1", level: .info, text: "All your machines are busy (3 of 3). This thread starts by itself when one is free.")),
            ],
            status: ThreadStatusState(tone: .agent, mark: .boot, text: "Waiting for a machine", since: ago(3 * 60)),
            pendingApproval: nil,
            turnOpen: false,
            connection: .connecting,
            isLoadingOlder: false,
            hasOlder: false
        )
    }

    // MARK: Earlier: paused, every artifact kind

    static func rateLimit() -> ThreadScreenState {
        ThreadScreenState(
            id: "ratelimit",
            title: "Rate-limit login endpoint",
            tone: .idle,
            machine: MachineState(title: "api-runner", subtitle: "Ubuntu 24.04 · 4 vCPU", status: .paused, detail: nil),
            power: MachinePowerState(phase: .paused, shutsDownAt: ahead(70 * 3600), cost: "$0.46", repo: "northwind/api"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "Rate-limit POST /login to 5 attempts a minute per IP and per account. Record a video of the lockout working.", isSteer: false, fate: .taken)),
                .reasoning(ReasoningState(id: "r1", text: "There's already a Redis client; a sliding window per key is enough.", streaming: false, durationText: "4s")),
                .steps(StepsState(id: "s1", steps: [
                    StepState(id: "s1a", title: "Add the limiter middleware", status: .ok, detail: "edit src/auth/limiter.ts src/auth/routes.ts", output: nil, outputTruncated: false, durationText: "3.0s", exitCode: nil, terminalID: nil),
                    StepState(id: "s1b", title: "Run the auth tests", status: .ok, detail: "pnpm vitest run src/auth", output: " Tests  38 passed (38)", outputTruncated: false, durationText: "9.2s", exitCode: 0, terminalID: "agent"),
                    StepState(id: "s1c", title: "Record the lockout in the browser", status: .ok, detail: "browser: open http://localhost:3000/login; type wrong password ×6", output: nil, outputTruncated: false, durationText: "48s", exitCode: nil, terminalID: nil),
                    StepState(id: "s1d", title: "Push the branch and open a PR", status: .ok, detail: "git push -u origin feat/login-rate-limit\ngh pr create --fill", output: "https://github.com/northwind/api/pull/489", outputTruncated: false, durationText: "4.4s", exitCode: 0, terminalID: "agent"),
                ])),
                .quiet(QuietState(id: "q1", text: "pushed feat/login-rate-limit in northwind/api 0000000→a41f2c9", mono: true)),
                .artifact(ArtifactState(id: "art-video", kind: .video, title: "Lockout after five attempts", detail: "0:42 · 3.1 MB", expired: false, link: nil, thumbnail: SampleArtifacts.thumbnail(for: "art-video"), length: "0:42")),
                .artifact(ArtifactState(id: "art-shot", kind: .screenshot, title: "Login page, locked", detail: "1280×800 · 214 KB", expired: false, link: nil, thumbnail: SampleArtifacts.thumbnail(for: "art-shot"))),
                .artifact(ArtifactState(id: "art-diff", kind: .diff, title: "Changes", detail: "+86 −4 · 3 files", expired: false, link: nil)),
                .artifact(ArtifactState(id: "art-file", kind: .file, title: "load-test.txt", detail: "12 KB", expired: false, link: nil)),
                .artifact(ArtifactState(id: "art-pdf", kind: .file, title: "Load test report", detail: "1 page · 18 KB", expired: false, link: nil)),
                .artifact(ArtifactState(id: "art-zip", kind: .file, title: "Playwright traces", detail: "2.3 MB", expired: false, link: nil)),
                .artifact(ArtifactState(id: "art-pr", kind: .pullRequest, title: "Rate-limit POST /login (#489)", detail: "github.com", expired: false, link: URL(string: "https://github.com/northwind/api/pull/489"))),
                .artifact(ArtifactState(id: "art-preview", kind: .preview, title: "Preview deployment", detail: "login-rl.preview.northwind.dev", expired: false, link: URL(string: "https://login-rl.preview.northwind.dev"))),
                .artifact(ArtifactState(id: "art-old", kind: .video, title: "First attempt (before the fix)", detail: "1:10 · 5.4 MB", expired: true, link: nil)),
                .agentText(AgentTextState(id: "a1", text: "Logins are limited to **5 a minute** per IP and per account; the sixth gets `429` with `Retry-After`. The video shows the lockout and the recovery after a minute.", streaming: false)),
                .turnEnd(TurnEndState(id: "e1", outcome: .completed, detail: "3m 12s · $0.41")),
                .changes(ChangesState(id: "e1", files: [
                    FileChangeState(path: "src/auth/limiter.ts", added: 38, removed: 0),
                    FileChangeState(path: "src/auth/routes.ts", added: 4, removed: 1),
                    FileChangeState(path: "test/auth/limiter.test.ts", added: 52, removed: 0),
                ])),
            ],
            status: ThreadStatusState(tone: .idle, mark: .rest, text: "Paused", since: nil),
            pendingApproval: nil,
            turnOpen: false,
            connection: .live,
            isLoadingOlder: false,
            hasOlder: false
        )
    }

    // MARK: Earlier: resolved approvals, a cancelled message, stopped by you

    static func review482() -> ThreadScreenState {
        ThreadScreenState(
            id: "review482",
            title: "Address review on #482",
            tone: .idle,
            machine: MachineState(title: "infra-runner", subtitle: "Ubuntu 24.04 · 2 vCPU", status: .paused, detail: nil),
            power: MachinePowerState(phase: .paused, shutsDownAt: ahead(50 * 3600), cost: "$0.27", repo: "northwind/infra"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "Address Dana's review on #482, then ship it.", isSteer: false, fate: .taken)),
                .agentText(AgentTextState(id: "a1", text: "Addressed all four comments. Tests pass. Pushing to trunk needs your approval.", streaming: false)),
                .approval(ApprovalState(
                    id: "ap1", kind: .pushDefaultBranch, summary: "Push to trunk in northwind/infra",
                    details: [
                        ApprovalDetail(label: "Repository", value: "northwind/infra", mono: true),
                        ApprovalDetail(label: "Branch", value: "trunk", mono: true),
                        ApprovalDetail(label: "Commits", value: "7d1e0b3 → 2c94fa8", mono: true),
                    ],
                    resolution: .approved, enforced: true
                )),
                .quiet(QuietState(id: "q1", text: "pushed trunk in northwind/infra 7d1e0b3→2c94fa8", mono: true)),
                .approval(ApprovalState(
                    id: "ap2", kind: .deploy, summary: "Deploy trunk to production?",
                    details: [ApprovalDetail(label: "Target", value: "prod-eu-1", mono: true)],
                    resolution: .denied, enforced: false
                )),
                .approval(ApprovalState(
                    id: "ap3", kind: .spend, summary: "Buy a larger runner for the load test ($4.80)?",
                    details: [ApprovalDetail(label: "Cost", value: "$4.80 (the agent's estimate)", mono: false)],
                    resolution: .cancelled(by: "the turn closed"), enforced: false
                )),
                .userMessage(UserMessageState(id: "m2", text: "Also bump the Terraform provider.", isSteer: false, fate: .cancelled(reason: "you stopped the turn"))),
                .turnEnd(TurnEndState(id: "e1", outcome: .stopped(reason: "Stopped by you"), detail: "6m 40s")),
                .quiet(QuietState(id: "q2", text: "Machine paused", mono: false)),
            ],
            status: ThreadStatusState(tone: .idle, mark: .rest, text: "Paused", since: nil),
            pendingApproval: nil,
            turnOpen: false,
            connection: .live,
            isLoadingOlder: false,
            hasOlder: false
        )
    }

    // MARK: Earlier: a plain question and answer

    static func ciMondays() -> ThreadScreenState {
        ThreadScreenState(
            id: "cimondays",
            title: "Why is CI slow on Mondays?",
            tone: .idle,
            machine: MachineState(title: "web-runner", subtitle: "Ubuntu 24.04 · 4 vCPU", status: .shutDown, detail: nil),
            power: MachinePowerState(phase: .shutDown, cost: "$0.04", repo: "northwind/checkout-web"),
            entries: [
                .userMessage(UserMessageState(id: "m1", text: "Why is CI slow on Mondays?", isSteer: false, fate: .taken)),
                .agentText(AgentTextState(id: "a1", text: "The dependency cache key includes the week number, so every Monday starts cold: about **4 minutes** of installs per job. Keying it on the lockfile hash alone fixes it.", streaming: false)),
                .turnEnd(TurnEndState(id: "e1", outcome: .completed, detail: "48s · $0.06")),
            ],
            status: ThreadStatusState(tone: .idle, mark: .rest, text: "Shut down", since: nil),
            pendingApproval: nil,
            turnOpen: false,
            connection: .live,
            isLoadingOlder: false,
            hasOlder: false
        )
    }

    /// Older events for `node22` when the timeline asks for them.
    static func olderNode22() -> [TimelineEntry] {
        [
            .quiet(QuietState(id: "old-q1", text: "Thread created · Opus 4.5", mono: false)),
            .quiet(QuietState(id: "old-q2", text: "Woke on a new machine", mono: false)),
        ]
    }
}

extension SampleData {
    /// A long turn with tool retries, interleaved progress and repeated sleep events.
    static func activityHistory() -> ThreadScreenState {
        var thread = ciMondays()
        thread.id = "activity-history"
        thread.title = "Build a photo gallery"
        thread.entries = [
            .userMessage(UserMessageState(id: "prompt", text: "Can you build me a simple photo gallery?",
                                          isSteer: false, fate: .taken))
        ]
        func call(_ category: WorkCategory, _ tool: String, _ title: String, _ input: String, failed: Bool = false) {
            let id = String(thread.entries.count)
            let step = StepState(id: id, title: title, status: failed ? .error : .ok, detail: input,
                                 output: failed ? "The gallery is still loading." : nil, outputTruncated: false,
                                 durationText: "42ms", exitCode: nil, terminalID: nil, tool: tool, category: category)
            thread.entries.append(.steps(StepsState(id: id, steps: [step])))
        }
        func say(_ text: String) {
            thread.entries.append(.agentText(AgentTextState(id: String(thread.entries.count), text: text, streaming: false)))
        }
        thread.entries.append(.reasoning(ReasoningState(id: "plan", text: "Inspect the project first.",
                                                        streaming: false, durationText: "1s")))
        call(.files, "read", "SKILL.md", "/workspace/SKILL.md")
        call(.terminal, "bash", "List files", "pwd && ls -la")
        say("I’ll put everything in one HTML file and check the layout on a narrow screen.")
        call(.files, "write", "index.html", "/workspace/gallery/index.html")
        say("The page is ready to preview.")
        call(.terminal, "bash", "Start preview", "python3 -m http.server 8080")
        call(.browser, "browser_open", "Open page", "http://localhost:8080/index.html")
        call(.browser, "browser_eval", "Run a script in the page", "gallery.activeImage", failed: true)
        call(.browser, "browser_snapshot", "Read the page", "Gallery")
        say("The first image was still loading. I’ll check it again after the page settles.")
        for check in ["Images", "Keyboard controls", "Swipe gestures", "Captions"] {
            call(.browser, "browser_eval", "Run a script in the page", check)
            call(.browser, "browser_screenshot", "Screenshot of the page", check)
            say("\(check) checked.")
        }
        call(.terminal, "bash", "Stop preview", "kill $preview")
        say("""
        I built a responsive photo gallery in `/workspace/gallery/index.html`. Open it in any browser.

        - **Browse** by swiping or using the arrow keys.
        - **Zoom** by tapping a photo. Tap again to return to the grid.

        I checked the layout on a narrow screen and tested keyboard navigation. The first preview loaded slowly, but the images appeared on the next check.
        """)
        thread.entries.append(.turnEnd(TurnEndState(id: "end", outcome: .completed, detail: "<$0.01 · 1m 11s")))
        for i in 1...4 {
            thread.entries.append(.quiet(QuietState(id: "pause-\(i)", text: "Machine paused", mono: false, isMachineRest: true)))
        }
        thread.entries.append(.quiet(QuietState(id: "off", text: "Machine shut down · work saved", mono: false, isMachineRest: true)))
        return thread
    }
}
