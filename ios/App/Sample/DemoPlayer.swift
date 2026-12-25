import Foundation
import NanodeProto

/// Plays a story into a demo thread the way an agent would write it: a
/// thought and a message stream in word by word, a command prints while it
/// runs. What was sent meanwhile is heard at the next step, as for real.
@MainActor
final class DemoPlayer {
    typealias Story = @MainActor (DemoPlayer) async throws -> Void

    let threadID: String
    private weak var model: DemoAppModel?
    private var playing: Task<Void, Never>?
    /// Set while a story is told at once, up to the point asked for: time
    /// passes in the log and not on the clock.
    private var isHurried = false

    init(model: DemoAppModel, threadID: String) {
        self.model = model
        self.threadID = threadID
    }

    var isPlaying: Bool { playing != nil }

    /// Tells `story`; one that is `hurried` is over when this returns to
    /// the screen, or where it says `slowDown()`.
    func play(hurried: Bool = false, _ story: @escaping Story) {
        playing?.cancel()
        isHurried = hurried
        playing = Task { [weak self] in
            guard let self else { return }
            try? await story(self)
            if !Task.isCancelled { self.playing = nil }
        }
    }

    /// The user's stop.
    func stop() {
        playing?.cancel()
        playing = nil
        change { $0.stop() }
    }

    // MARK: What a story is told with

    func change(_ body: (inout DemoThread) -> Void) {
        model?.change(threadID) { thread in
            if !isHurried { thread.wind(ago: 0) }
            body(&thread)
        }
    }

    /// What is being written or run says `text` by now.
    private func grow(_ item: String, _ kind: DeltaKind, to text: String) {
        model?.grow(threadID, item: item, kind, to: text)
    }

    /// From here on it is played, not told at once.
    func slowDown() { isHurried = false }

    func wait(_ seconds: TimeInterval) async throws {
        if isHurried { change { $0.pass(seconds) } } else { try await Task.sleep(for: .seconds(seconds)) }
    }

    func think(_ text: String) async throws {
        try await write(text, as: .reasoning) { .reasoning(text: $0) }
        try await wait(0.3)
    }

    func say(_ text: String) async throws {
        change { $0.hear() }
        try await write(text, as: .text) { .agentMessage(text: $0) }
        try await wait(0.5)
    }

    /// Calls one after another; `printing` is what the last one prints
    /// while it runs, a line at a time.
    func run(_ calls: DemoCall..., printing: [String] = []) async throws {
        for (i, call) in calls.enumerated() {
            change {
                $0.hear()
                $0.begin(call)
            }
            let lines = i == calls.count - 1 ? printing : []
            if lines.isEmpty || isHurried {
                try await wait(call.seconds)
            } else {
                for n in lines.indices {
                    try await wait(call.seconds / Double(lines.count + 1))
                    grow(call.id, .toolOutput, to: lines[...n].joined(separator: "\n") + "\n")
                }
                try await wait(call.seconds / Double(lines.count + 1))
            }
            change { $0.finish(call) }
            try await wait(0.35)
        }
    }

    /// Words arrive as a model sends them: a few at a time, evenly.
    private func write(_ text: String, as kind: DeltaKind, _ detail: (String) -> ItemDetail) async throws {
        var item = ""
        change { item = $0.open(detail("")) }
        if isHurried {
            change { $0.pass(3) }
        } else {
            try await wait(0.7)
            var shown = text.startIndex
            while shown < text.endIndex {
                shown = text.index(shown, offsetBy: 7, limitedBy: text.endIndex) ?? text.endIndex
                grow(item, kind, to: String(text[..<shown]))
                try await wait(0.05)
            }
        }
        change { $0.close(item, detail(text)) }
    }
}

/// The stories the demo plays.
enum DemoStories {
    /// Send, find, fix, prove, ask: the demo's first thread, up to the
    /// decision it ends on.
    static func flake(_ p: DemoPlayer) async throws {
        try await p.wait(1.6)
        p.change { thread in
            thread.machine(.active, .userMessage)
            thread.startTurn()
        }
        try await p.think(
            "A flake that only shows on WebKit is usually timing. Reproduce it first, then find what sets the total and what it races with."
        )
        try await p.say(
            "I'll reproduce the flake on WebKit first, then trace where the cart's total gets set. No changes until I know what is racing."
        )
        try await p.run(
            .bash(
                "pnpm test:e2e --project=webkit --repeat-each=20", "Reproduce on WebKit",
                """
                Running 20 tests using 4 workers

                  ✓  1 cart.spec.ts:12 adds an item (1.2s)
                  ✘  7 cart.spec.ts:31 applies the promo total (3.0s)

                    Expected: "$75.60"
                    Received: "$84.00"

                  3 failed
                  17 passed (41s)
                """, exit: 1, took: 6),
            printing: [
                "Running 20 tests using 4 workers", "  ✓  1 cart.spec.ts:12 adds an item (1.2s)",
                "  ✓  4 cart.spec.ts:31 applies the promo total (1.1s)",
                "  ✘  7 cart.spec.ts:31 applies the promo total (3.0s)",
                "  ✓ 12 cart.spec.ts:31 applies the promo total (1.2s)",
                "  ✘ 18 cart.spec.ts:31 applies the promo total (3.0s)",
            ])
        try await p.run(
            .grep("setTotal", in: "src", "src/cart/useCart.ts:7\nsrc/cart/useCart.ts:10\nsrc/cart/useCart.ts:11"),
            .read("src/cart/useCart.ts", SampleCode.useCart),
            .read(
                "src/cart/promo.ts",
                "export async function applyPromo(lines: Line[], code: string) {\n  const { percent } = await api.get(`/promos/${code}`);\n  return discount(subtotal(lines), percent);\n}"
            ),
            .read(
                "src/cart/CartSummary.tsx",
                "export function CartSummary({ lines, code }: Props) {\n  const { total } = useCart(lines, code);\n  return <output data-testid=\"total\">{format(total)}</output>;\n}"
            ),
            .read(
                "e2e/cart.spec.ts",
                "test(\"applies the promo total\", async ({ page }) => {\n  await page.goto(\"/cart?code=SPRING10\");\n  await expect(page.getByTestId(\"total\")).toHaveText(\"$75.60\");\n});"
            ))
        try await p.think(
            "The cart shows the subtotal, then the promo's answer replaces it. WebKit answers later, so the test sometimes reads the first number. And a slow answer to an old cart can still win."
        )
        try await p.run(
            .edit("src/cart/useCart.ts", SampleCode.useCartBroken, SampleCode.useCartFixed),
            .edit(
                "src/cart/CartSummary.tsx",
                "  const { total } = useCart(lines, code);\n  return <output data-testid=\"total\">{format(total)}</output>;",
                "  const { total, isPricing } = useCart(lines, code);\n  return (\n    <output data-testid=\"total\" aria-busy={isPricing}>\n      {total ? format(total) : \"…\"}\n    </output>\n  );"
            ),
            .bash("pnpm tsc --noEmit", "Type check", took: 1.8))
        try await p.run(
            .bash(
                "pnpm test:e2e --project=webkit --repeat-each=20", "Run WebKit again, 20 times",
                "Running 20 tests using 4 workers\n\n  20 passed (39s)", took: 5),
            printing: [
                "Running 20 tests using 4 workers", "  ✓  3 cart.spec.ts:31 applies the promo total (1.1s)",
                "  ✓  9 cart.spec.ts:31 applies the promo total (1.0s)",
                "  ✓ 14 cart.spec.ts:31 applies the promo total (1.2s)",
                "  ✓ 20 cart.spec.ts:31 applies the promo total (1.1s)",
            ])
        try await p.say(
            """
            Found it. The cart showed the **subtotal** until the promo code's answer came, and WebKit answers later than the others, so the test sometimes read the wrong number.

            - The total now waits for the answer
            - An answer to an older cart no longer wins

            **20 of 20** WebKit runs pass. I'd like to push the fix straight to `main`.
            """)
        p.slowDown()
        p.change { thread in
            let old = "4e1c9a2" + String(repeating: "0", count: 33), new = "9b07d3f" + String(repeating: "0", count: 33)
            thread.approval(
                "ap-push-main", .pushDefaultBranch, "Push to main in \(thread.repoName)",
                PushDefaultBranchDetails(
                    repo: thread.repoName, ref: "refs/heads/main", oldSHA: old, newSHA: new
                ).details)
        }
    }

    static func flakePushed(_ p: DemoPlayer) async throws {
        p.change { $0.resolve(.approved) }
        try await p.wait(0.6)
        let push = DemoCall.bash(
            "git push origin HEAD:main", "Push to main",
            "To github.com:northwind/checkout-web.git\n   4e1c9a2..9b07d3f  HEAD -> main")
        p.change { $0.begin(push) }
        try await p.wait(2.2)
        // The server sees GitHub take it before the command is back.
        p.change {
            $0.pushed("main", from: "4e1c9a2", to: "9b07d3f")
            $0.finish(push)
        }
        try await p.wait(1.2)
        p.change { $0.made("art-run", .video, "WebKit, 20 of 20 runs", bytes: 3_240_000, seconds: 42) }
        try await p.wait(0.7)
        try await p.say(
            "Pushed. The cart waits for the promo code before it shows a total, and all 20 WebKit runs pass. The recording is the last of them."
        )
        p.change { $0.endTurn(cents: 34) }
    }

    static func flakeKept(_ p: DemoPlayer) async throws {
        p.change { $0.resolve(.denied) }
        try await p.wait(0.6)
        try await p.say("Understood, I won't push to `main`. The fix stays on `fix/safari-flake` for you to merge.")
        p.change { $0.endTurn(cents: 31) }
    }

    /// Any other thread: a short turn that looks and answers.
    static func answer(_ p: DemoPlayer) async throws {
        try await p.wait(1)
        try await p.think("A small follow-up. Keep the branch, and check what it touches first.")
        try await p.run(.bash("git status --short", "See what is changed", "", took: 0.4), .read("README.md"))
        try await p.say("Got it. I'll fold that into the next step.")
        p.change { $0.endTurn(cents: 2) }
    }

    static func backfill(_ p: DemoPlayer) async throws {
        p.change { $0.resolve(.approved) }
        try await p.wait(0.6)
        try await p.run(
            .bash(
                "pnpm db:migrate --env=staging", "Run the migration on staging",
                "0042_webhook_backoff: 18112 rows\nDone in 3.8s", took: 4),
            printing: [
                "0042_webhook_backoff: adding next_attempt_at", "0042_webhook_backoff: 9000 rows",
                "0042_webhook_backoff: 18112 rows",
            ])
        try await p.say("Ran it. **18,112** events are back in the queue, and the worker is delivering them now.")
        p.change { $0.endTurn(cents: 19) }
    }

    static func noBackfill(_ p: DemoPlayer) async throws {
        p.change { $0.resolve(.denied) }
        try await p.wait(0.6)
        try await p.say("Okay, I won't run it. The change to the retries is ready without the backfill.")
        p.change { $0.endTurn(cents: 17) }
    }

    /// Two subagents take turns, so their calls interleave as they do for
    /// real; the agent carries on when both are done.
    static func fanOut(_ p: DemoPlayer) async throws {
        let calls: [DemoCall] = [
            .read("api/src/refunds/handler.ts"), .grep("Math.round", in: "api/src", "api/src/refunds/amount.ts:9"),
            .read("api/src/ledger/write.ts"),
            .bash(
                "pnpm vitest run packages/money --seed 1841", "Shrink the counterexample",
                "      Tests  12 passed (12)", took: 3),
            .read("packages/money/src/round.ts"), .read("api/src/refunds/amount.ts"),
            .grep("perLine", in: "src", "src/orders/build.ts:44"),
            .bash("pnpm vitest run api/refunds", "Run the refund tests", "      Tests  9 passed (9)", took: 2),
        ]
        for (i, call) in calls.enumerated() {
            let call = call.by(i % 2 == 0 ? "ag-3" : SampleBackground.sheetAgentID)
            p.change { $0.begin(call) }
            try await p.wait(1.6)
            p.change { $0.finish(call) }
            try await p.wait(0.4)
        }
        p.change {
            $0.finish(
                SampleBackground.fanOut[2].done(
                    "Refunds round on the sum, like the cart. They are not where the cent goes.", took: 84))
        }
        try await p.wait(2)
        p.change {
            $0.finish(
                SampleBackground.fanOut[1].done(
                    "The smallest cart is three of one item at $33.35 with a 15% promo: the API rounds each line, the app rounds the sum. Test added in `packages/money/test/total.prop.test.ts`.",
                    took: 96))
        }
        try await p.wait(1)
        try await p.say(
            "Found it. The order builder rounds **each line**; the cart and the receipt round **the sum**. Three of an item at $33.35 with 15% off is $85.04 one way and $85.05 the other. Refunds are not involved."
        )
        p.change { $0.endTurn(cents: 52) }
    }

    /// The task a turn waited for is over.
    static func suiteEnded(failed: Bool) -> DemoPlayer.Story {
        { p in
            try await p.wait(1.5)
            try await p.say(
                failed
                    ? "The suite finished: **63 passed, 1 failed**. The saved-card test still times out, on a different locator this time. The output has the trace."
                    : "The run was stopped before it finished, so I can't say the suite passes.")
            p.change { $0.endTurn(cents: 41) }
        }
    }
}
