import Foundation
import NanodeProto
import Testing

// A call in words: what was done, to what, and what came of it. Every
// command here is one an agent typed, or close to it.

private func step(
    _ action: StepAction, _ status: StepStatus = .ok, output: String? = nil, exit: Int? = nil, ms: Int64? = nil
) -> StepState {
    StepState(id: "s", action: action, status: status, output: output, durationMs: ms, exitCode: exit)
}

private func shell(_ command: String, _ note: String? = nil) -> StepAction { .shell(command: command, note: note) }

@Suite("A command in words")
struct ShellWordsTests {
    @Test(arguments: [
        // The setup around a command is not what it is for.
        ("cd api && pnpm install --frozen-lockfile && pnpm test 2>&1 | tail -40", "Ran the tests"),
        ("uv run pytest", "Ran the tests"),
        ("timeout 60 pnpm test", "Ran the tests"),
        ("bash -lc 'pnpm test'", "Ran the tests"),
        ("for i in 1 2 3; do pnpm vitest run limiter; done", "Ran the tests"),
        ("pnpm lint && pnpm typecheck && pnpm test", "Ran the checks"),
        ("npx tsc --noEmit", "Checked types"),
        ("turbo run build --filter=web", "Built the project"),
        ("pnpm add -D vitest @types/node", "Installed vitest and @types/node"),
        // Work that leaves the machine.
        ("git add -A && git commit -m 'Fix it' && git push origin HEAD:main", "Committed and pushed main"),
        ("git push --force-with-lease origin fix/safari", "Force-pushed fix/safari"),
        ("git checkout -b fix/safari-flake", "Created the branch fix/safari-flake"),
        ("gh pr create --title 'Fix it' --body 'x'", "Opened a pull request"),
        // Looking at files.
        ("sed -n '1,80p' src/limiter.ts", "Read limiter.ts"),
        ("cat a.ts b.ts | head", "Read 2 files"),
        ("ls -la src/auth", "Looked in auth"),
        ("rg -n \"promoTotal\" src", "Searched for “promoTotal”"),
        // Changing them.
        ("sed -i '' 's/a/b/' src/limiter.ts", "Edited limiter.ts"),
        ("cat > src/limiter.ts <<'EOF'\nexport {}\nEOF", "Wrote limiter.ts"),
        ("sleep 5 && curl localhost:3000", "Requested localhost:3000"),
        // A command it does not know is said as it was typed.
        ("flarp --wibble wobble", "Ran flarp"),
    ])
    func readsAs(command: String, words: String) {
        #expect(StepWords(step(shell(command))).then == words)
    }

    @Test func aCommitSaysItsFirstLine() {
        let command = """
            git add -A && git commit -m "$(cat <<'EOF'
            Use one Redis script for the limiter

            The old one read and wrote in two round trips.
            EOF
            )"
            """
        #expect(StepWords(step(shell(command))).then == "Committed “Use one Redis script for the limiter”")
    }

    @Test func theAgentsOwnNoteIsUsedForACommandNobodyKnows() {
        let dryRun = shell("node scripts/backfill.js --dry", "Run the backfill as a dry run")
        #expect(StepWords(dryRun).now == "Running the backfill as a dry run")
        #expect(StepWords(step(dryRun)).then == "Ran the backfill as a dry run")
        let redis = shell("redis-cli -u $URL ping && redis-cli keys '*'", "Check Redis is up and list its keys")
        #expect(StepWords(step(redis)).then == "Checked Redis is up")
    }
}

@Suite("A call in words")
struct StepWordsTests {
    @Test func itSaysWhatIsBeingDoneAndThenWhatWasDone() {
        let edit = StepAction.edit(path: "src/limiter.ts", changes: [TextChange(old: "a\nb", new: "a\nc\nd")])
        #expect(StepWords(edit).now == "Editing limiter.ts")
        let done = StepWords(step(edit))
        #expect(done.then == "Edited limiter.ts")
        #expect((done.added, done.removed) == (2, 1))
        #expect(StepWords(step(edit, .error)).then == "Couldn't edit limiter.ts")
        let stopped = StepWords(step(edit, .interrupted))
        #expect((stopped.then, stopped.outcome) == ("Was editing limiter.ts", "Stopped"))
    }

    @Test func aFailureSaysHowItFailedAndAFindingSaysWhatWasFound() {
        let tests = StepWords(step(shell("pnpm test"), .error, output: " Tests  2 failed | 239 passed (241)", exit: 1))
        #expect(tests.then == "Ran the tests")
        #expect(tests.outcome == "2 failed")
        #expect(tests.isTrouble)
        let push = StepWords(step(shell("git push origin main"), .error, output: "rejected", exit: 1))
        #expect(push.then == "Couldn't push main")
        #expect(push.outcome == "Exit 1")
    }

    @Test func aCheckThatSaysNoWasMadeAllTheSame() {
        let bug = shell("node scripts/repro.js", "Reproduce the double charge")
        let shown = StepWords(step(bug, .error, output: "charged twice", exit: 1))
        #expect((shown.then, shown.outcome) == ("Reproduced the double charge", "Exit 1"))
        #expect(shown.isTrouble)
        let port = StepWords(step(shell("nc -z localhost 5432", "Check the database is up"), .error, exit: 1))
        #expect(port.then == "Checked the database is up")
        // What claims a good end is not claimed of a bad one.
        let fix = StepWords(step(shell("node scripts/repro.js", "Verify the fix"), .error, exit: 1))
        #expect(fix.then == "Couldn't verify the fix")
        // Without an exit the call itself failed, and the check was not made.
        #expect(StepWords(step(.readTask(title: "Dev server"), .error)).then == "Couldn't check Dev server")
    }

    @Test func aSearchThatFindsNothingIsNoFailure() {
        let none = StepWords(step(shell("rg promoTotal"), .error, output: "", exit: 1))
        #expect(none.outcome == "No matches")
        #expect(!none.isTrouble)
        let some = StepWords(step(shell("rg promoTotal"), output: "a.ts:1:promoTotal\nb.ts:9:promoTotal\n"))
        #expect(some.outcome == "2 matches")
    }

    @Test func whatLiesBesideTheWorkIsNoFileOfIt() {
        let notes = "/var/lib/nanode/notes.md"
        let kept = StepWords(step(.edit(path: notes, changes: [TextChange(old: "a", new: "b\nc")])))
        #expect((kept.then, kept.kind) == ("Updated its notes", .note))
        #expect((kept.added, kept.removed, kept.path) == (0, 0, nil))
        let written = StepWords(step(.write(path: notes, text: "a\nb"), output: "Created the file"))
        #expect((written.then, written.outcome) == ("Updated its notes", nil))
        #expect(StepWords(step(.read(path: notes))).then == "Read its notes")
        #expect(StepWords(step(shell("cat >> \(notes) <<'EOF'\n- done\nEOF"))).then == "Updated its notes")
        #expect(StepWords(step(shell("tail -n 50 /var/lib/nanode/tasks/t1.log"))).then == "Checked a task")
        // The project may have a file of that name.
        #expect(StepWords(step(.edit(path: "/workspace/api/notes.md", changes: []))).then == "Edited notes.md")
        #expect(StepWords(step(.saveSetup(command: "pnpm install"))).then == "Saved a setup step")
    }

    @Test func aToolFromAConnectedServerIsNamedForIt() {
        #expect(StepWords.tool("mcp__linear__get_issue") == "Linear (get issue)")
        #expect(StepWords(step(.other(title: "mcp__linear__get_issue", input: nil))).then == "Used Linear (get issue)")
    }

    @Test func bothHarnessesNamesReadAsOneAction() {
        func action(_ tool: String, _ input: JSONValue) -> StepAction {
            StepAction(ToolCall(tool: tool, channel: .files, input: input, status: .ok), title: "t")
        }
        let change = [TextChange(old: "a", new: "b")]
        #expect(
            action("Edit", ["file_path": "x.ts", "old_string": "a", "new_string": "b"])
                == .edit(path: "x.ts", changes: change))
        #expect(
            action("edit", ["path": "x.ts", "edits": [["oldText": "a", "newText": "b"]]])
                == .edit(path: "x.ts", changes: change))
        #expect(action("Read", ["file_path": "x.ts"]) == action("read", ["path": "x.ts"]))
        #expect(action("record_setup_step", ["command": "pnpm install"]) == .saveSetup(command: "pnpm install"))
        // A call that lacks what its words need keeps the machine's title.
        #expect(action("Read", [:]) == .other(title: "t", input: nil))
    }
}

@Suite("What an output says came of it")
struct StepOutcomeTests {
    @Test(arguments: [
        (
            "\u{1B}[2m      Tests \u{1B}[22m \u{1B}[1m\u{1B}[32m241 passed\u{1B}[39m\u{1B}[22m (241)", "241 passed",
            false
        ),
        ("Test Files  1 failed | 11 passed (12)\n     Tests  2 failed | 239 passed (241)", "2 failed", true),
        ("Tests:       63 passed, 63 total", "63 passed", false),
        ("=========== 38 passed, 1 failed in 9.21s ===========", "1 failed", true),
        ("  20 passed (39.1s)", "20 passed", false),
        ("  12 passing (40ms)\n  1 failing", "1 failed", true),
        ("test result: ok. 12 passed; 0 failed\ntest result: ok. 30 passed; 0 failed", "42 passed", false),
        ("ok  \tnorthwind/api\t0.2s\nok  \tnorthwind/auth\t0.4s", "2 packages passed", false),
        ("--- FAIL: TestLimit (0.00s)\nFAIL\tnorthwind/api\t0.2s", "1 failed", true),
        ("Executed 12 tests, with 1 failure (0 unexpected) in 0.4 seconds", "1 failed", true),
        ("✔ Test run with 35 tests in 4 suites passed after 0.2 seconds.", "35 passed", false),
        ("24 examples, 0 failures", "24 passed", false),
    ])
    func tests(output: String, text: String, bad: Bool) {
        #expect(StepOutcome.read(.tests, output: output, failed: bad) == StepOutcome.Result(text: text, bad: bad))
    }

    @Test func anOutputWithoutASummaryHasNoOutcome() {
        #expect(StepOutcome.read(.tests, output: "Segmentation fault", failed: true) == nil)
        #expect(StepOutcome.read(.build, output: "Done in 3s", failed: false) == nil)
    }

    @Test func typesAndLint() {
        let tsc = "src/a.ts(3,1): error TS2322: no\nsrc/b.ts(9,4): error TS2345: no"
        #expect(StepOutcome.read(.types, output: tsc, failed: true) == .init(text: "2 errors", bad: true))
        let eslint = "✖ 12 problems (3 errors, 9 warnings)"
        #expect(StepOutcome.read(.lint, output: eslint, failed: true) == .init(text: "12 problems", bad: true))
        #expect(StepOutcome.read(.types, output: "", failed: false) == .init(text: "no problems", bad: false))
    }
}

@Suite("An edit's lines")
struct LineDiffTests {
    @Test func onlyWhatChangedIsMarked() {
        let change = TextChange(old: "one\ntwo\nthree\n", new: "one\n2\nthree\nfour\n")
        #expect(LineDiff.lines([change]).map(\.text) == [" one", "-two", "+2", " three", "+four"])
        #expect(LineDiff.counts([change])! == (2, 1))
    }

    @Test func severalChangesHaveAGapBetweenThem() {
        let lines = LineDiff.lines([TextChange(old: "a", new: "b"), TextChange(old: "", new: "c")])
        #expect(lines.map(\.text) == ["-a", "+b", "⋯", "+c"])
    }

    @Test func aTextTheMachineCutIsNotCounted() {
        let cut = TextChange(old: "a", new: "b\n…[1234 bytes cut]")
        #expect(LineDiff.counts([cut]) == nil)
    }
}
