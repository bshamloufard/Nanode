import Foundation
import NanodeProto
import NanodeSync

/// Sample threads for background work: tasks running, a turn waiting on
/// one, every way a task ends, a paused machine, subagents at work and
/// done, a thread that started others and one that was started. Fiction,
/// like the rest of the demo.
enum SampleBackground {
    static let devTaskID = "task-dev"
    static let e2eTaskID = "task-e2e"
    static let buildTaskID = "task-build"
    /// The agent `-demoScene agent-sheet` opens.
    static let sheetAgentID = "ag-2"

    static func threads() -> [DemoThread] {
        [waiting(), tasks(), agents(), child(), started(), agentsDone(), taskFailed(), tasksAsleep()]
    }

    // MARK: Tasks

    /// A turn that only waits for a task, with the task's last line.
    static func waiting() -> DemoThread {
        var t = DemoThread(
            "waiting", "Fix the saved-card checkout test", repo: "northwind/checkout-web", ago: 302, cents: 38)
        t.ask("The saved-card test fails on main. Fix it and run the whole e2e suite before you say it's done.")
        t.think(
            "The Pay button's label carries the total, which changed with the promo fix. Read the total off the page instead, then run everything against a dev server.",
            3)
        t.run(
            .read("e2e/checkout.spec.ts", SampleCode.checkoutSpec),
            .edit(
                "e2e/checkout.spec.ts", "  await page.getByRole(\"button\", { name: \"Pay $75.60\" }).click();",
                "  const total = await page.getByTestId(\"total\").innerText();\n  await page.getByRole(\"button\", { name: `Pay ${total}` }).click();"
            ))
        t.startTask(devTaskID, "Dev server", "pnpm dev --port 3000", notify: false)
        t.pass(20)
        t.startTask(e2eTaskID, "End-to-end tests", "pnpm test:e2e --workers=4 --reporter=line")
        t.say(
            "The spec reads the total from the page now. The whole suite is running against a local server: 64 tests, usually about six minutes. I'll wait for it and tell you what it finds."
        )
        t.samples = [
            devTaskID: TaskSample(
                activity: [0, 0.2, 0, 0, 0.1], lastLine: "GET /checkout 200 in 41ms", lastOutputAt: ago(8)),
            e2eTaskID: TaskSample(
                activity: [0.3, 0.7, 0.4, 0.9, 0.6], lastLine: SampleLog.plain(40), lastOutputAt: ago(1)),
        ]
        return t
    }

    /// The agent at work with two tasks running beside it, one of them a
    /// server that never holds the turn.
    static func tasks() -> DemoThread {
        var t = DemoThread("tasks", "Speed up the product page", repo: "northwind/checkout-web", ago: 270, cents: 29)
        t.ask(
            "The product page takes four seconds to become interactive on a phone. Find out why and fix what you can.")
        t.startTask("task-install", "Install dependencies", "pnpm install --frozen-lockfile")
        t.run(
            .read("app/product/[slug]/page.tsx"), .read("next.config.mjs"),
            .grep(
                "\"use client\"", in: "app/product",
                "app/product/gallery.tsx:1:\"use client\"\napp/product/reviews.tsx:1:\"use client\"\napp/product/layout.tsx:1:\"use client\""
            ))
        t.pass(16)
        t.endTask("task-install", .exited, exit: 0)
        t.say(
            "The whole layout is a client component, so the page ships everything. I'll keep a server up to measure against, and build with the analyzer on to see how much that is."
        )
        t.startTask(devTaskID, "Dev server", "pnpm dev --port 3000", notify: false)
        t.startTask(buildTaskID, "Bundle analysis for the product page route", "ANALYZE=1 pnpm build --filter=web")
        let measure = DemoCall.bash(
            "pnpm lighthouse http://localhost:3000/product/aurora-lamp --preset=mobile",
            "Measure the page with Lighthouse")
        t.begin(measure)
        t.streaming[measure.id] = [.toolOutput: "Running Lighthouse 3 times…\n  run 1: TTI 4.1s\n"]
        t.samples = [
            devTaskID: TaskSample(
                activity: [0, 0.2, 0, 0, 0.1], lastLine: "GET /product/aurora-lamp 200 in 212ms", lastOutputAt: ago(8)),
            buildTaskID: TaskSample(
                activity: [0.8, 0.5, 0.9, 0.2, 0.7], lastLine: "○ Compiling /product/[slug] ...", lastOutputAt: ago(2)),
        ]
        return t
    }

    /// Every way a task ends, in the timeline and in the sheet.
    static func taskFailed() -> DemoThread {
        var t = DemoThread("task-failed", "Migrate the image pipeline to sharp", ago: 3.2 * 3600, cents: 112)
        t.ask("Move image resizing from ImageMagick to sharp and re-encode what we have.")
        t.run(
            .read("src/images/worker.ts"),
            .edit(
                "src/images/worker.ts", "  await exec(`convert ${input} -resize ${w} ${output}`);",
                "  await sharp(input).resize(w).toFile(output);"))
        t.startTask("t-lost", "Thumbnail backfill", "node scripts/backfill-thumbs.mjs --all")
        t.say(
            "The worker is ported. The backfill and the re-encode are long, so they run in the background while I fix the tests."
        )
        t.startTask("t-timeout", "Full image re-encode", "node scripts/reencode.mjs --quality=82")
        t.pass(1_200)
        t.endTask("t-lost", .lost)
        t.notice(.warning, "The machine was replaced. Work that was not pushed is restored from the last checkpoint.")
        t.startTask("t-agent", "Preview server", "pnpm preview --port 4173", notify: false)
        t.pass(1_200)
        t.endTask("t-timeout", .timedOut, after: 3_600_000)
        t.endTask("t-agent", .stopped, by: .agent)
        t.startTask(
            "t-user", "Watch mode for the image worker with a very long title that has to be cut",
            "pnpm --filter image-worker dev --watch --inspect=0.0.0.0:9229 --max-old-space-size=4096", notify: false)
        t.pass(3.2)
        t.endTask("t-user", .stopped, by: .user)
        t.startTask(e2eTaskID, "Image pipeline tests", "pnpm vitest run packages/images")
        t.startTask("t-ok", "Type check", "pnpm tsc --noEmit")
        t.pass(5)
        t.endTask("t-ok", .exited, exit: 0)
        t.pass(218)
        t.endTask(e2eTaskID, .exited, exit: 1)
        t.say(
            "Types check. The pipeline tests still fail on **two** of the AVIF cases; the output shows which. The backfill was lost with the old machine and has to be started again."
        )
        t.endTurn(cents: 104)
        return t
    }

    /// A paused machine: its tasks are frozen with it.
    static func tasksAsleep() -> DemoThread {
        var t = DemoThread(
            "tasks-asleep", "Storybook for the design tokens", repo: "northwind/checkout-web", ago: 26 * 3600, cents: 18
        )
        t.ask("Set up Storybook for the token package and leave it running so I can look later.")
        t.run(
            .bash(
                "pnpm dlx storybook@latest init --package-manager pnpm", "Add Storybook to the tokens package",
                "Storybook was successfully installed.", took: 38),
            .write(
                "packages/tokens/stories/colour.stories.tsx",
                "export default { title: \"Colour\" };\n\nexport const Greys = () => <Swatches of={greys} />;"))
        t.startTask("t-story", "Storybook", "pnpm storybook --port 6006 --no-open", notify: false)
        t.say("Storybook is set up and running on port 6006. It stays up while the machine does.")
        t.endTurn(cents: 16)
        t.pass(300)
        t.machine(.warm)
        t.shutsDownAt = SampleData.ahead(60 * 3600)
        return t
    }

    // MARK: Subagents

    /// The fan-out `DemoStories.fanOut` moves along.
    static let fanOut: [DemoCall] = [
        .subagent(
            "ag-1", "Map every place the cart total is computed",
            "Find every function that computes or rounds the cart total, in the web app and the API. List file, function and how it rounds."
        ),
        .subagent(
            sheetAgentID, "Reproduce the one-cent difference and shrink it to the smallest cart",
            "Using what we know about the promo fix, write a failing test that shows the web total and the API total differing by one cent. Narrow it to the smallest cart that shows it.",
            forked: true),
        .subagent(
            "ag-3", "Check how refunds round",
            "Read the refund path in the API and say whether it rounds per line or on the sum."),
    ]

    /// Three subagents at work in one turn.
    static func agents() -> DemoThread {
        var t = DemoThread("agents", "Totals differ by one cent", ago: 82, cents: 44)
        t.ask("Support says the total in the app and on the receipt sometimes differ by a cent. Find out why.")
        t.think(
            "Rounding in more than one place. Split it: one maps where totals are computed, one reproduces it from what we already know, one checks refunds.",
            5)
        t.say("This smells like rounding done in two different orders. I'm looking at it from three sides at once.")
        for agent in fanOut { t.begin(agent) }
        t.pass(2)
        t.run(
            DemoCall.grep("total", in: "src", "src/cart/reducer.ts:31\nsrc/receipt/email.ts:12").by("ag-1"),
            DemoCall.bash("git show 9b07d3f --stat", "Read the promo fix", " src/cart/promo.ts | 8 ++--", took: 0.4)
                .by("ag-2"),
            DemoCall.read("src/cart/reducer.ts").by("ag-1"),
            DemoCall.write(
                "packages/money/test/total.prop.test.ts",
                "test(\"totals agree for any cart\", () => {\n  fc.assert(fc.property(cart, (c) => web(c) === api(c)));\n});"
            ).by("ag-2"),
            DemoCall.read("api/src/orders/build.ts").by("ag-1"),
            DemoCall.bash(
                "pnpm vitest run packages/money", "Run it",
                " ✘ totals agree for any cart\n   Counterexample: [{price: 3335, qty: 3, promo: 0.15}]\n   web 8504  api 8505\n\n      Tests  1 failed | 11 passed (12)",
                exit: 1, took: 6.1
            ).by("ag-2"),
            DemoCall.read("packages/money/src/tax.ts").by("ag-1"))
        t.finish(
            fanOut[0].done(
                "Four places compute the total: the cart reducer, the order builder, the receipt email and the promo preview. Only the order builder rounds per line; the others round the sum.",
                took: 38))
        return t
    }

    /// A finished fan-out: done, a fork done, a failure, one interrupted.
    static func agentsDone() -> DemoThread {
        var t = DemoThread("agents-done", "Security pass before the audit", ago: 3_700, cents: 83)
        t.ask("Go through auth, billing, webhooks and admin for unchecked input before the audit next week.")
        let agents: [(call: DemoCall, reads: Int, trouble: Set<Int>)] = [
            (.subagent("agd-1", "Audit the auth module", "Audit src/auth for unchecked input."), 9, []),
            (.subagent("agd-2", "Audit the billing module", "Audit src/billing the same way.", forked: true), 41, []),
            (.subagent("agd-3", "Audit the webhooks module", "Audit src/webhooks the same way."), 5, [2, 4]),
            (.subagent("agd-4", "Audit the admin routes", "Audit src/admin the same way."), 3, []),
        ]
        for agent in agents { t.begin(agent.call) }
        for agent in agents {
            for i in 0..<agent.reads {
                var call = DemoCall.bash(
                    "rg -n 'req\\.(body|query)' src/part-\(i)", "Look for raw input", "src/part-\(i)/routes.ts:12"
                ).by(agent.call.id)
                if agent.trouble.contains(i) { call = call.done("rg: src/part-\(i): No such file", exit: 2) }
                t.begin(call)
                t.pass(0.4)
                t.finish(call)
            }
        }
        t.finish(
            agents[0].call.done(
                "No unchecked input reaches a query. Two handlers trust `x-forwarded-for` without a proxy allowlist.",
                took: 41))
        t.finish(agents[1].call.done("Clean. Every amount goes through `Money.parse`.", took: 72))
        t.finish(agents[2].call.done("It ran out of steps before it finished (30 of 30).", exit: 1, took: 124))
        t.say(
            "Auth and billing are clean apart from one thing: two auth handlers trust `x-forwarded-for`. The webhooks pass ran out of steps and the admin pass was cut short, so those two still need doing."
        )
        t.endTurn(cents: 71)
        return t
    }

    // MARK: Threads an agent started

    static let childTitle = "Extract the invoice PDF renderer"

    /// A thread whose agent started two others: one still there, one deleted.
    static func started() -> DemoThread {
        var t = DemoThread("started", "Split the billing module out of the monolith", ago: 480, cents: 52)
        t.ask("Plan how to split billing out of the monolith, and start on whatever can be done separately.")
        t.run(
            .bash("madge --json src/billing | jq 'keys | length'", "See what billing depends on", "64", took: 2.2),
            .read("src/billing/index.ts"), .read("src/billing/invoice/render.ts"), .read("src/billing/dunning/send.ts"),
            .write(
                "docs/billing-split.md",
                "# Splitting billing out\n\n1. The invoice renderer, which depends on nothing else\n2. Dunning emails\n3. The ledger, last"
            ))
        t.say(
            "The plan is in `docs/billing-split.md`. Two pieces don't depend on the rest, so I've started a thread for each. They have their own machines and carry on by themselves; I'm not waiting for them."
        )
        t.spawned("child", childTitle)
        t.spawned("gone", "Move the dunning emails to the new templates")
        t.endTurn(cents: 47)
        return t
    }

    /// A thread another thread's agent started: its first input says so,
    /// and the chip under the header leads back.
    static func child() -> DemoThread {
        var t = DemoThread("child", childTitle, ago: 370, cents: 19)
        t.parent = "started"
        t.trigger(
            .thread, "Started by the agent in another thread",
            """
            Another thread's agent started this thread.

            Extract the invoice PDF renderer from src/billing/invoice into packages/invoice-pdf.

            Keep its public function `renderInvoice(invoice)` as it is. Move its tests with it. Do not change how invoices are numbered. Open a draft PR when the tests pass.
            """)
        t.think("The renderer imports two helpers from billing. They move with it, or it takes them as arguments.", 4)
        t.run(
            .read("src/billing/invoice/render.ts"),
            .grep(
                "import", in: "src/billing/invoice",
                "render.ts:3:import { money } from \"../money\";\nrender.ts:4:import { address } from \"../address\";"),
            .bash(
                "mkdir -p packages/invoice-pdf/src && git mv src/billing/invoice/render.ts packages/invoice-pdf/src/",
                "Move the renderer", took: 0.4),
            .write(
                "packages/invoice-pdf/package.json",
                "{\n  \"name\": \"@northwind/invoice-pdf\",\n  \"main\": \"src/render.ts\"\n}"))
        t.begin(.bash("pnpm vitest run packages/invoice-pdf", "Run the renderer's tests"))
        return t
    }

    private static func ago(_ s: TimeInterval) -> Date { SampleData.ahead(-s) }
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
        return
            "  \(esc)32m✓\(esc)0m \(esc)2m\(n)\(esc)0m \(spec).spec.ts:\(12 + (n * 7) % 180) \(name) \(esc)2m(\(seconds)s)\(esc)0m\n"
    }

    static func plain(_ n: Int) -> String {
        let spec = specs[n % specs.count], name = cases[(n * 3) % cases.count]
        return
            "✓ \(n) \(spec).spec.ts:\(12 + (n * 7) % 180) \(name) (\(String(format: "%.1f", 0.6 + Double((n * 37) % 40) / 10))s)"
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
        out +=
            "  \(esc)31m✘\(esc)0m \(esc)2m12\(esc)0m checkout.spec.ts:58 pays with a saved card \(esc)2m(12.0s)\(esc)0m\n"
        out += "    \(esc)31mError:\(esc)0m Timed out 10000ms waiting for expect(locator).toBeVisible()\n"
        out += "    Locator: getByRole('button', { name: 'Pay $75.60' })\n"
        return out
    }()
}
