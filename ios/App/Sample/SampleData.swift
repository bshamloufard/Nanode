import Foundation
import NanodeProto
import NanodeSync

/// Sample threads, written as the logs a server would hold: every kind of
/// timeline entry, every thread status and every approval state is in one
/// of them. Fiction: the names, repositories and numbers are made up for
/// the demo.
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
            ModelChoice(
                id: "claude-opus-5-5", name: "Opus 5.5", description: "For complex work and everyday tasks",
                efforts: efforts, defaultEffort: "medium"),
            ModelChoice(
                id: "claude-fable-5-2", name: "Fable 5.2", description: "For your toughest challenges",
                efforts: efforts, defaultEffort: "high"),
            ModelChoice(
                id: "claude-sonnet-5-5", name: "Sonnet 5.5", description: "Most efficient for simpler tasks",
                efforts: efforts, defaultEffort: "high"),
            ModelChoice(
                id: "claude-haiku-5-5", name: "Haiku 5.5", description: "Fastest for quick tasks",
                efforts: efforts, defaultEffort: "medium"),
        ]
    }()

    static func ahead(_ seconds: TimeInterval) -> Date { Date.now.addingTimeInterval(seconds) }

    /// The thread list, newest activity first; `SampleBackground` has the
    /// threads with background work and subagents.
    static func threads() -> [DemoThread] {
        [stripe(), nightly(), node22(), receipts(), playwright(), rateLimit(), review482(), ciMondays()]
            + SampleBackground.threads()
    }

    // MARK: Needs you: a pending approval the agent asked for (not enforced)

    /// Dozens of runs, to try the page on: the others are short.
    static func long() -> DemoThread {
        var t = DemoThread("long", "Dark mode for receipts", ago: 90_000)
        for n in 0..<60 {
            t.ask(
                [
                    "Dark mode for receipts, please. The barcode must stay readable.",
                    "The total is wrong with a promo code", "Try it on a small phone too",
                ][n % 3])
            t.think("The receipt has its own styles, so the page's dark mode never reaches it.", 2)
            t.say("I'll look at how the receipt is drawn first, then change its colours and check the barcode.")
            t.run(
                .read("src/receipt.css", "a\nb"), .read("src/Barcode.tsx", "a"), .grep("receipt"),
                .edit("src/receipt\(n).css", "color: black", "color: var(--ink)"),
                .bash("npx vitest run", "Run the tests", " Tests  2 failed | 239 passed (241)", exit: 1, took: 9))
            t.say(
                "Two tests still expect black. The barcode needs its white ground, so I'll keep that and change the rest.\n\n- The ground follows the page\n- The barcode keeps its own"
            )
            t.run(
                .edit("src/Barcode.tsx", "fill=\"black\"", "fill=\"var(--ink)\""),
                .bash("npx vitest run", "Run the tests", " Tests  241 passed (241)", took: 9),
                .bash("git commit -am 'Dark mode for receipts'", "Commit", "[main 4e1d0aa] Dark mode for receipts"))
            t.say(
                "Receipts follow the dark mode now, and the **barcode** keeps its white ground so that a scanner can read it."
            )
            t.endTurn(cents: 31)
            t.pass(600)
        }
        return t
    }

    static func stripe() -> DemoThread {
        var t = DemoThread("stripe", "Stripe webhook retries", ago: 1_240, cents: 90)
        t.unread = true
        t.ask(
            "Webhook deliveries that fail more than 3 times are dropped. Make retries back off exponentially and backfill the ones we lost last week."
        )
        t.think(
            "The worker decides when to try again. See how it counts attempts, and what happens to an event after its last one.",
            3.2)
        t.run(
            .grep(
                "dropped", in: "src/webhooks",
                """
                src/webhooks/worker.ts:14:    if (event.attempts >= 3) return markDropped(event.id);
                src/webhooks/store.ts:31:export async function markDropped(id: string) {
                src/webhooks/store.ts:33:    `UPDATE webhook_events SET status = 'dropped' WHERE id = $1`,
                """),
            .read("src/webhooks/worker.ts", SampleCode.webhookWorker),
            .read("src/webhooks/store.ts", SampleCode.webhookStore),
            .bash(
                "psql $STAGING_URL -c \"select count(*) from webhook_events where status = 'dropped'\"",
                "Count the dropped events", " count\n-------\n 18112\n(1 row)\n", took: 1.1))
        t.say(
            """
            The worker retries **immediately**, three times, and then drops the event. Last week that happened to **18,112** of them, and every one is still in the table.

            I'll space the retries out, and add a migration that puts the dropped events back in the queue.
            """)
        t.run(
            .edit(
                "src/webhooks/worker.ts",
                "  if (!ok) {\n    if (event.attempts >= 3) return markDropped(event.id);\n    await retry(event);\n  }",
                """
                  if (!ok) {
                    const delay = BACKOFF_SECS[event.attempts];
                    if (delay === undefined) return markDropped(event.id);
                    await retryAt(event, secondsFromNow(delay));
                  }
                """),
            .write("migrations/0042_webhook_backoff.sql", SampleCode.webhookMigration),
            .edit(
                "src/webhooks/store.ts",
                "    `SELECT * FROM webhook_events WHERE status = 'pending' LIMIT 100`,",
                """
                    `SELECT * FROM webhook_events
                      WHERE status = 'pending' AND next_attempt_at <= now()
                      ORDER BY next_attempt_at LIMIT 100`,
                """),
            .bash(
                "pnpm vitest run src/webhooks", "Run the worker's tests", SampleCode.webhookTestsFailing, exit: 1,
                took: 6.4))
        t.think(
            "The delays are in seconds and the test's clock moves in milliseconds, so the second attempt never comes due.",
            2.1)
        t.run(
            .edit("src/webhooks/worker.test.ts", "    clock.tick(30);", "    clock.tick(30 * 1000);"),
            .bash(
                "pnpm vitest run src/webhooks", "Run the worker's tests",
                """
                 ✓ src/webhooks/store.test.ts (4 tests) 96ms
                 ✓ src/webhooks/worker.test.ts (12 tests) 812ms

                 Test Files  2 passed (2)
                      Tests  16 passed (16)
                   Duration  2.31s
                """, took: 5.9))
        t.say(
            """
            Retries now wait longer each time:

            | Attempt | Waits |
            | --- | --- |
            | 2 | 30 seconds |
            | 3 | 2 minutes |
            | 4 | 10 minutes |
            | 5 | 1 hour |
            | 6 | 6 hours |

            After the sixth the event is dropped, as before. The same schedule as [Stripe's own](https://docs.stripe.com/webhooks#retries), cut short.

            The backfill is ready, but it changes live rows on staging, so I'd like your go-ahead first.
            """)
        t.approval(
            "ap-stripe", .other, "Run the backfill migration on staging?",
            [
                "Command": "pnpm db:migrate --env=staging", "Rows": "18,112 webhook events",
                "Reversible": "yes, with the down migration",
            ])
        return t
    }

    // MARK: Needs you: failed, after a CI trigger

    static func nightly() -> DemoThread {
        var t = DemoThread("nightly", "Nightly e2e on main", repo: "northwind/checkout-web", ago: 4_100, cents: 21)
        t.unread = true
        t.machine(.waking, .trigger)
        t.machine(.active, .trigger)
        t.trigger(
            .githubCI, "CI failed: e2e on main",
            """
            The workflow "e2e" failed on main at 9b07d3f.

              ✘ checkout.spec.ts:58 pays with saved card (12.0s)
                Error: Timed out 10000ms waiting for expect(locator).toBeVisible()
                Locator: getByRole('button', { name: 'Pay $75.60' })
              1 failed · 63 passed (2m 41s)
            """, run: "https://github.com/northwind/checkout-web/actions/runs/1234567")
        t.think(
            "The Pay button's label has the total in it, and the total changed with yesterday's promo fix. The test may still look for the old one.",
            3)
        t.run(
            .read("e2e/checkout.spec.ts", SampleCode.checkoutSpec),
            .bash(
                "pnpm test:e2e checkout.spec.ts:58", "Reproduce the failing spec",
                """
                Running 1 test using 1 worker

                  ✘  1 checkout.spec.ts:58:3 › pays with saved card (12.0s)

                    Error: Timed out 10000ms waiting for expect(locator).toBeVisible()
                    Locator: getByRole('button', { name: 'Pay $75.60' })

                  1 failed
                """, exit: 1, took: 14.2))
        t.say(
            "Reproduced. The button now reads **Pay $64.26**: the promo fix applies the discount before the label is drawn, and the spec still expects the old total. I'll make it read the total from the page."
        )
        let edit = DemoCall.edit("e2e/checkout.spec.ts", "", "")
        t.begin(edit)
        t.pass(40)
        t.endTurn(
            .failed,
            error: ErrorInfo(
                code: "sandbox_lost", message: "The machine was lost. Send a message to try again on a new one."))
        t.state = .failed
        return t
    }

    // MARK: Running: a long turn, compacted once, steered, with a message waiting

    static func node22() -> DemoThread {
        var t = DemoThread("node22", "Upgrade to Node 22", ago: 26 * 3600, cents: 62)
        t.ask("Which Node version does the API run on, and is anything keeping us from 22?")
        t.run(
            .read(".nvmrc", "18.19.0"), .read("Dockerfile", SampleCode.dockerfile),
            .read("package.json", SampleCode.packageJSON),
            .grep("node-version", in: ".github/workflows", ".github/workflows/ci.yml:18:          node-version: 18"),
            .fetch(
                "https://nodejs.org/en/blog/release/v22.0.0",
                "Node.js 22 ships V8 12.4, require(esm) behind a flag, a WebSocket client and glob()."),
            .bash(
                "pnpm why node-sass", "See who still needs node-sass", "node-sass 9.0.0\n└── @northwind/email 3.1.0",
                took: 1.4))
        t.say(
            """
            The API runs on **Node 18.19**, pinned in four places:

            - `.nvmrc`
            - `Dockerfile`
            - `.github/workflows/ci.yml`
            - `engines` in `package.json`

            Nothing refuses 22. One package needs a rebuild: `node-sass`, which only the email templates use.
            """)
        t.endTurn(cents: 9)
        t.unloaded = t.events.count

        t.wind(ago: 14 * 60)
        t.ask("Upgrade the API to Node 22 and fix whatever breaks.")
        t.think(
            "Bump the four pins together and reinstall. Then let the type checker and the tests say what broke, in that order.",
            2.4)
        t.say("I'll move all four pins together, then fix what the type checker and the suite find.")
        t.run(
            .edit(".nvmrc", "18.19.0", "22.12.0"),
            .edit("Dockerfile", "FROM node:18-bookworm-slim AS build", "FROM node:22-bookworm-slim AS build"),
            .edit(".github/workflows/ci.yml", "          node-version: 18", "          node-version-file: .nvmrc"),
            .edit("package.json", "    \"node\": \">=18\"", "    \"node\": \">=22\""),
            .bash("pnpm install", "Install dependencies", "Packages: +1204 -38\nDone in 21.4s", took: 22),
            .bash(
                "pnpm tsc --noEmit", "Type check",
                """
                src/http/client.ts(12,3): error TS2300: Duplicate identifier 'fetch'.
                src/http/upload.ts(40,9): error TS2345: Argument of type 'Readable' is not assignable to parameter of type 'BodyInit'.
                types/fetch.d.ts(3,18): error TS2300: Duplicate identifier 'fetch'.

                Found 3 errors in 3 files.
                """, exit: 2, took: 8.1))
        t.think(
            "Node types `fetch` itself now, so our own declaration collides with it. Drop ours, then give the upload a web stream.",
            2.8)
        t.run(
            .read(
                "types/fetch.d.ts",
                "declare module \"node:http\" {}\n\ndeclare function fetch(url: string, init?: object): Promise<Response>;"
            ),
            .read("src/http/upload.ts", SampleCode.upload),
            .bash("git rm types/fetch.d.ts", "Remove our own fetch types", "rm 'types/fetch.d.ts'", took: 0.2),
            .edit(
                "src/http/upload.ts", "    body: createReadStream(file),",
                "    body: Readable.toWeb(createReadStream(file)),\n    duplex: \"half\","),
            .bash("pnpm tsc --noEmit", "Type check again", "", took: 7.8))
        t.say(
            "Types are clean. The only real change so far: Node 22 brings its own `fetch` types, so ours are gone and the upload sends a web stream."
        )
        t.run(
            .bash(
                "pnpm test", "Run the whole suite",
                """
                 ✓ auth/session.test.ts (22)
                 ✓ billing/invoice.test.ts (31)
                 ✘ crypto/sign.test.ts (9) 4 failed
                   Error: error:0308010C:digital envelope routines::unsupported

                 Test Files  1 failed | 41 passed (42)
                      Tests  4 failed | 508 passed (512)
                """, exit: 1, took: 63))
        t.pass(2)
        t.compact(from: 171_400, to: 18_200)
        t.run(
            .read("src/crypto/sign.ts", SampleCode.sign),
            .grep(
                "createHash", in: "src",
                "src/crypto/sign.ts:8:  const hash = createHash(\"md4\");\nsrc/cache/key.ts:5:  return createHash(\"md4\").update(key).digest(\"hex\");"
            ))
        t.think(
            "OpenSSL 3 dropped md4. Nothing outside reads these digests, so sha256 is safe, and the cache only has to warm up again.",
            3.4)
        t.message("Skip the flaky billing snapshot tests for now.", mode: .steer)
        t.run(
            .edit("src/crypto/sign.ts", "  const hash = createHash(\"md4\");", "  const hash = createHash(\"sha256\");")
        )
        t.hear()
        t.run(
            .edit(
                "src/cache/key.ts", "  return createHash(\"md4\").update(key).digest(\"hex\");",
                "  return createHash(\"sha256\").update(key).digest(\"hex\");"),
            .edit(
                "vitest.config.ts", "    exclude: [\"dist/**\"],",
                "    // Flaky on slow machines: back once the fonts are pinned.\n    exclude: [\"dist/**\", \"billing/**/*.snap.test.ts\"],"
            ))
        t.wind(ago: 21)
        t.message("When you're done, open a draft PR.")
        let suite = DemoCall.bash("pnpm test", "Run the whole suite")
        t.begin(suite)
        t.streaming[suite.id] = [
            .toolOutput: " ✓ auth/session.test.ts (22)\n ✓ billing/invoice.test.ts (31)\n ✓ crypto/sign.test.ts (9)\n"
        ]
        return t
    }

    // MARK: Running: waking, with a message waiting for it

    static func receipts() -> DemoThread {
        var t = DemoThread(
            "receipts", "Dark mode for receipts", repo: "northwind/checkout-web", ago: 5 * 3600, cents: 31)
        t.ask("Add a dark theme to the emailed receipts.")
        t.run(
            .read("emails/receipt.html"),
            .edit(
                "emails/receipt.html", "  <style>",
                "  <meta name=\"color-scheme\" content=\"light dark\">\n  <style>\n    @media (prefers-color-scheme: dark) {\n      body { background: #111; color: #eee; }\n    }"
            ),
            .bash(
                "pnpm emails:preview receipt --dark", "Render the dark receipt", "Wrote preview/receipt-dark.png",
                took: 3.2))
        t.say("Receipts now follow the reader's own setting, and stay light in mail apps that ignore it.")
        t.pass(60)
        t.endTurn(cents: 22)
        t.pass(300)
        t.machine(.warm)
        t.wind(ago: 4)
        t.message("Gmail on Android inverts the logo. Can you check?")
        t.machine(.waking, .userMessage)
        return t
    }

    // MARK: Running: waiting for a free machine (waiting, not failure)

    static func playwright() -> DemoThread {
        var t = DemoThread("playwright", "Bump Playwright to 1.50", repo: "northwind/checkout-web", ago: 180, cents: 0)
        t.connection = .connecting
        t.waitingForSlot = true
        t.state = .waking
        t.message("Bump Playwright to 1.50 and update the snapshots.")
        t.notice(.info, "All your machines are busy (3 of 3). This thread starts by itself when one is free.")
        return t
    }

    // MARK: Earlier: paused, every artifact kind

    static func rateLimit() -> DemoThread {
        var t = DemoThread("ratelimit", "Rate-limit login endpoint", ago: 2.2 * 3600, cents: 46)
        t.unread = true
        t.ask(
            "Rate-limit POST /login to 5 attempts a minute per IP and per account. Record a video of the lockout working."
        )
        t.think(
            "There is already a Redis client, so a sliding window per key is enough. Count before checking the password, or the limit tells an attacker which accounts exist.",
            4)
        t.run(
            .read("src/auth/routes.ts", SampleCode.authRoutes),
            .read(
                "src/redis.ts",
                "import Redis from \"ioredis\";\n\nexport const redis = new Redis(process.env.REDIS_URL);"),
            .grep("429", in: "src"),
            .write("src/auth/limiter.ts", SampleCode.limiter),
            .edit(
                "src/auth/routes.ts", "  const user = await verify(req.body);",
                """
                  if (!(await allow(`ip:${req.ip}`)) || !(await allow(`acct:${req.body.email}`))) {
                    return res.status(429).set("Retry-After", "60").end();
                  }
                  const user = await verify(req.body);
                """),
            .write("test/auth/limiter.test.ts", SampleCode.limiterTest),
            .bash(
                "pnpm vitest run src/auth test/auth", "Run the auth tests",
                " Test Files  4 passed (4)\n      Tests  38 passed (38)\n   Duration  4.02s", took: 9.2))
        t.say("The limiter works in the tests. Now the real page, with the recording running.")
        t.run(
            .nanode("record_screen", ["action": "start", "title": "Lockout after five attempts"]),
            .browser("open", ["url": "http://localhost:3000/login"], took: 1.6),
            .browser("type", ["element": "Email", "text": "dana@northwind.dev"]),
            .browser("type", ["element": "Password", "text": "wrong"]),
            .browser("click", ["element": "Sign in"]), .browser("click", ["element": "Sign in"]),
            .browser("click", ["element": "Sign in"]),
            .browser("click", ["element": "Sign in"]), .browser("click", ["element": "Sign in"]),
            .browser("click", ["element": "Sign in"]),
            .browser("screenshot"),
            .nanode("record_screen", ["action": "stop"]))
        t.made("art-video", .video, "Lockout after five attempts", bytes: 3_240_000, seconds: 42)
        t.made("art-shot", .screenshot, "Login page, locked", bytes: 214_000)
        t.run(
            .bash(
                "git push -u origin feat/login-rate-limit", "Push the branch",
                "branch 'feat/login-rate-limit' set up to track 'origin/feat/login-rate-limit'.", took: 2.2))
        t.pushed("feat/login-rate-limit", to: "a41f2c9")
        t.run(.nanode("open_pull_request", ["title": "Rate-limit POST /login"]))
        t.made(
            "art-pr", .pullRequest, "Rate-limit POST /login (#489)", link: "https://github.com/northwind/api/pull/489")
        t.made("art-preview", .preview, "Preview deployment", link: "https://login-rl.preview.northwind.dev")
        t.made("art-pdf", .file, "Load test report", bytes: 18_000)
        t.made("art-file", .file, "load-test.txt", bytes: 12_000)
        t.made("art-diff", .diff, "Changes", bytes: 4_100)
        t.made("art-zip", .file, "Playwright traces", bytes: 2_412_544)
        t.made("art-old", .video, "First attempt (before the fix)", bytes: 5_400_000, seconds: 70, expired: true)
        t.say(
            """
            Logins are limited to **5 a minute**, per address and per account. The sixth gets a `429` with `Retry-After`, whether or not the account exists.

            The video shows the lockout, and the recovery a minute later. The pull request has the rest.
            """)
        t.pass(40)
        t.endTurn(cents: 41)
        t.readChanges(after: String(t.events.count))
        t.pass(300)
        t.machine(.warm)
        t.shutsDownAt = ahead(70 * 3600)
        return t
    }

    // MARK: Earlier: resolved approvals, a cancelled message, stopped by you

    static func review482() -> DemoThread {
        var t = DemoThread("review482", "Address review on #482", repo: "northwind/infra", ago: 22 * 3600, cents: 27)
        t.ask("Address Dana's review on #482, then ship it.")
        t.run(
            .bash(
                "gh pr view 482 --comments", "Read the review",
                "dana: Pin the module version.\ndana: This variable is never used.\ndana: Why 0.0.0.0/0?\ndana: Missing tags.",
                took: 1.2),
            .edit("network/main.tf", "  cidr_blocks = [\"0.0.0.0/0\"]", "  cidr_blocks = [var.office_cidr]"),
            .edit(
                "network/main.tf", "  source = \"terraform-aws-modules/vpc/aws\"",
                "  source  = \"terraform-aws-modules/vpc/aws\"\n  version = \"5.8.1\""),
            .edit("network/variables.tf", "variable \"legacy_subnet\" {}\n", ""),
            .bash("terraform validate", "Validate", "Success! The configuration is valid.", took: 3.1))
        t.say("All four comments are addressed, and the plan is clean. Pushing to `main` needs your approval.")
        let old = "7d1e0b3" + String(repeating: "0", count: 33), new = "2c94fa8" + String(repeating: "0", count: 33)
        t.approval(
            "ap-push-infra", .pushDefaultBranch, "Push to main in northwind/infra",
            PushDefaultBranchDetails(repo: "northwind/infra", ref: "refs/heads/main", oldSHA: old, newSHA: new).details)
        t.pass(90)
        t.resolve(.approved)
        t.run(.bash("git push origin HEAD:main", "Push to main", "7d1e0b3..2c94fa8  HEAD -> main", took: 2))
        t.pushed("main", from: "7d1e0b3", to: "2c94fa8")
        t.approval("ap-deploy", .deploy, "Deploy main to production?", ["Target": "prod-eu-1"])
        t.pass(40)
        t.resolve(.denied)
        t.say("Understood, production stays as it is.")
        t.approval(
            "ap-spend", .spend, "Buy a larger runner for the load test ($4.80)?",
            ["Cost": "$4.80 (the agent's estimate)"])
        t.pass(30)
        t.message("Also bump the Terraform provider.")
        t.stop()
        t.pass(300)
        t.machine(.warm)
        t.shutsDownAt = ahead(50 * 3600)
        return t
    }

    // MARK: Earlier: a question and its answer

    static func ciMondays() -> DemoThread {
        var t = DemoThread(
            "cimondays", "Why is CI slow on Mondays?", repo: "northwind/checkout-web", ago: 3.1 * 86_400, cents: 4)
        t.ask("Why is CI slow on Mondays?")
        t.run(
            .bash(
                "gh run list --workflow ci.yml --limit 200 --json createdAt,updatedAt > runs.json",
                "List the last CI runs", took: 1.8),
            .bash(
                """
                python3 - <<'PY'
                import json
                from datetime import datetime
                from statistics import median

                days = {}
                for run in json.load(open("runs.json")):
                    start, end = (datetime.fromisoformat(run[k]) for k in ("createdAt", "updatedAt"))
                    days.setdefault(start.strftime("%a"), []).append((end - start).seconds / 60)
                for day, times in days.items():
                    print(f"{day}  {median(times):4.1f} min")
                PY
                """, "Compare the days of the week",
                """
                Mon  11.8 min
                Tue   7.4 min
                Wed   7.6 min
                Thu   7.5 min
                Fri   7.3 min
                """, took: 1.1),
            .read(
                ".github/workflows/ci.yml",
                "      - uses: actions/cache@v4\n        with:\n          key: deps-${{ steps.week.outputs.number }}-${{ hashFiles('pnpm-lock.yaml') }}"
            ))
        t.say(
            """
            The dependency cache has the **week number** in its key, so every Monday starts with an empty cache: about four minutes of installs per job.

            Keying it on the lockfile alone fixes it:

            ```yaml
            key: deps-${{ hashFiles('pnpm-lock.yaml') }}
            ```
            """)
        t.pass(30)
        t.endTurn(cents: 6)
        t.state = .cold
        return t
    }
}
