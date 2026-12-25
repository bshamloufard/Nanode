import Foundation
import Testing

// What a step opens to.

private func part(_ action: StepAction, _ status: StepStatus = .ok, output: String? = nil) -> WorkPart {
    .step(StepState(id: "s", action: action, status: status, output: output))
}

private func edit(_ path: String, _ old: String, _ new: String) -> StepAction {
    .edit(path: path, changes: [TextChange(old: old, new: new)])
}

@Suite("What a step opens to")
struct StepEvidenceTests {
    @Test func everyEditOfOneFileIsOneDiff() {
        let all = StepEvidence.all(of: [part(edit("a.ts", "1", "2")), part(edit("a.ts", "3", "4"))])
        #expect(
            all == [.diff(path: "a.ts", changes: [TextChange(old: "1", new: "2"), TextChange(old: "3", new: "4")])])
        let two = StepEvidence.all(of: [part(edit("a.ts", "1", "2")), part(edit("b.ts", "3", "4"))])
        #expect(two.count == 2)
    }

    @Test func anEditThatFailedShowsWhyAndNoDiff() {
        let failed = StepEvidence(part(edit("a.ts", "1", "2"), .error, output: "String not found"))
        #expect(failed == .answer(facts: [.init(label: "Path", value: "a.ts")], output: "String not found"))
    }

    @Test func aReadIsTheFileWithoutTheToolsNumbers() {
        let read = StepEvidence(part(.read(path: "a.ts"), output: "    12→let a = 1\n    13→\n    14→let b = 2"))
        #expect(read == .file(path: "a.ts", text: "let a = 1\n\nlet b = 2", firstLine: 12))
        // Text that was never numbered is left as it is.
        #expect(StepEvidence.withoutNumbers("2024 was\na year") == ("2024 was\na year", 1))
    }

    @Test func aCommandIsWhatWasTypedAndWhatItPrinted() {
        #expect(
            StepEvidence(part(.shell(command: "ls", note: "List files"), output: "a.ts"))
                == .run(command: "ls", note: "List files", output: "a.ts"))
    }
}

@Suite("The folder a file is in")
struct FolderTests {
    @Test(arguments: [
        ("src/auth/limiter.ts", "src/auth"),
        ("/workspace/api/src/auth/limiter.ts", "src/auth"),
        ("/workspace/README.md", ""),
        ("README.md", ""),
    ])
    func asMuchAsTellsTwoApart(path: String, folder: String) {
        #expect(StepWords.folder(of: path) == folder)
    }
}
