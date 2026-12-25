import Foundation
import Testing

@Suite("A message's blocks")
nonisolated struct MarkdownBlocksTests {
    @Test func everyKindOfBlock() {
        let source = """
            ## What changed

            The limiter is **atomic** now.
            It runs one script.

            - One
              - Inside
            - [x] Done
            1. First

            > Quoted

            | File | Lines |
            | --- | ---: |
            | a.ts | 3 |

            ```ts
            const a = 1

            const b = 2
            ```
            ---
            """
        let blocks = MarkdownBlocks.split(source)
        #expect(
            blocks == [
                .heading("What changed", level: 2),
                .paragraph("The limiter is **atomic** now.\nIt runs one script."),
                .item(.init(marker: .bullet, depth: 0, text: "One")),
                .item(.init(marker: .bullet, depth: 1, text: "Inside")),
                .item(.init(marker: .task(done: true), depth: 0, text: "Done")),
                .item(.init(marker: .number("1."), depth: 0, text: "First")),
                .quote("Quoted"),
                .table([["File", "Lines"], ["a.ts", "3"]], hasHeader: true),
                .code("const a = 1\n\nconst b = 2", language: "ts"),
                .rule,
            ])
    }

    @Test func aFenceStillStreamingShowsWhatHasArrived() {
        #expect(
            MarkdownBlocks.split("Here:\n```ts\nconst a")
                == [.paragraph("Here:"), .code("const a", language: "ts")])
    }

    @Test func aMessageThatGrowsKeepsItsBlocks() {
        let source = "# One\n\nTwo is **bold**.\n\n- a\n- b\n\nThree"
        let whole = MarkdownBlocks.split(source)
        for end in source.indices {
            let part = MarkdownBlocks.split(String(source[..<end]))
            // All but the last, which is being written, are already final.
            #expect(Array(part.dropLast()) == Array(whole.prefix(max(0, part.count - 1))))
        }
    }

    @Test func whatIsStillArrivingShowsNoBareMarkers() {
        func shown(_ text: String) -> String { MarkdownBlocks.arriving(text) }
        #expect(shown("Two things:\n- ") == "Two things:\n")
        #expect(shown("Two things:\n1.") == "Two things:\n")
        #expect(shown("##") == "")
        #expect(shown("it is **") == "it is ")
        #expect(shown("run `") == "run ")
        #expect(shown("see [the fix](https://exa") == "see the fix")
        // What is whole, or has words of its own, stays.
        #expect(shown("- One") == "- One")
        #expect(shown("see [the fix](https://example.com) now") == "see [the fix](https://example.com) now")
        #expect(MarkdownBlocks.closed(shown("it is **bold**")) == "it is **bold**")
        #expect(MarkdownBlocks.split("The answer:\n42.") == [.paragraph("The answer:\n42.")])
    }

    @Test func wordsWithoutMarkers() {
        #expect(MarkdownBlocks.words("**Planning** the `fix`") == "Planning the fix")
        #expect(MarkdownBlocks.closed("it is **bo") == "it is **bo**")
    }

    // MARK: What each block is made of

    @Test func aParagraphKeepsItsLinesAndTheirSpaces() {
        #expect(MarkdownBlocks.split("One  \n  two\n\n\nthree") == [.paragraph("One  \n  two"), .paragraph("three")])
        #expect(MarkdownBlocks.split("") == [])
        #expect(MarkdownBlocks.split("\n \n\t\n") == [])
    }

    @Test func whatInterruptsAParagraph() {
        #expect(
            MarkdownBlocks.split("Words\n# Title\nmore") == [
                .paragraph("Words"), .heading("Title", level: 1), .paragraph("more"),
            ])
        #expect(
            MarkdownBlocks.split("Words\n- item") == [
                .paragraph("Words"), .item(.init(marker: .bullet, depth: 0, text: "item")),
            ])
        #expect(
            MarkdownBlocks.split("Words\n> said\nmore") == [.paragraph("Words"), .quote("said"), .paragraph("more")])
        #expect(MarkdownBlocks.split("Words\n| a |") == [.paragraph("Words"), .table([["a"]], hasHeader: false)])
        // A line of dashes under words is a rule here, and never their heading.
        #expect(MarkdownBlocks.split("Words\n---") == [.paragraph("Words"), .rule])
        #expect(MarkdownBlocks.split("Words\n===") == [.paragraph("Words\n===")])
    }

    @Test func headingsLoseTheirMarks() {
        #expect(MarkdownBlocks.split("### **Bold title** ##") == [.heading("Bold title", level: 3)])
        #expect(MarkdownBlocks.split("####### seven") == [.paragraph("####### seven")])
        #expect(MarkdownBlocks.split("#tag") == [.paragraph("#tag")])
    }

    @Test func aFenceHoldsWhateverIsInIt() {
        #expect(
            MarkdownBlocks.split("~~~\n# not a title\n\n```\n~~~\nafter")
                == [.code("# not a title\n\n```", language: nil), .paragraph("after")])
        // It ends with as many marks or more, and nothing after them.
        #expect(
            MarkdownBlocks.split("````md\n```\ncode\n````` \nafter") == [
                .code("```\ncode", language: "md"), .paragraph("after"),
            ])
        #expect(MarkdownBlocks.split("```\na\n``` no\n```") == [.code("a\n``` no", language: nil)])
        // Its own indent is taken off its lines, and no more than that.
        #expect(MarkdownBlocks.split("  ```js {1}\n    a\n b\n  ```") == [.code("  a\nb", language: "js")])
        // One that is on one line is a code span.
        #expect(MarkdownBlocks.split("```code```") == [.paragraph("```code```")])
        #expect(MarkdownBlocks.split("```") == [.code("", language: nil)])
        #expect(MarkdownBlocks.split("```\n\n") == [.code("\n", language: nil)])
    }

    @Test func anItemTakesInWhatIsUnderIt() {
        func item(_ text: String, _ depth: Int = 0, _ marker: MarkdownBlocks.Marker = .bullet) -> MarkdownBlocks.Block {
            .item(.init(marker: marker, depth: depth, text: text))
        }
        #expect(MarkdownBlocks.split("- one\nstill one\n- two") == [item("one still one"), item("two")])
        // A paragraph set in under it is more of it, also after a gap.
        #expect(
            MarkdownBlocks.split("- one\n\n  more\n  and more\n\nafter") == [
                item("one\nmore and more"), .paragraph("after"),
            ])
        #expect(
            MarkdownBlocks.split("- a\n  - b\n    - c\n  - d\n- e") == [
                item("a"), item("b", 1), item("c", 2), item("d", 1), item("e"),
            ])
        #expect(MarkdownBlocks.split("9) nine\n1234. no") == [item("nine 1234. no", 0, .number("9)"))])
        #expect(
            MarkdownBlocks.split("- [X] done\n- [ ] not") == [
                item("done", 0, .task(done: true)), item("not", 0, .task(done: false)),
            ])
    }

    @Test func aTablesCells() {
        #expect(
            MarkdownBlocks.split("| a \\| b | `x|y` |\n|---|:-:|\n| 1 |") == [
                .table([["a | b", "`x|y`"], ["1"]], hasHeader: true)
            ])
        #expect(MarkdownBlocks.split("| a | b") == [.table([["a", "b"]], hasHeader: false)])
    }

    // MARK: A message that grows

    /// Everything that a later line can change, or that ends late.
    static let samples = [
        "# One\n\nTwo is **bold** and `code`.\nstill two\n\n- a\n- b\n  - c\n\n  more of c\n\nThree\n---\nFour\n===\n",
        "Here:\n```ts\nconst a = 1\n\n```\nand\n````md\n```\nin\n```\n````\n~~~\nopen to the end\n\n",
        "- one\n\n  ```sh\n  make\n    test\n  ```\n- two\n1. three\n   four\n10) five\n\nsix",
        "| a | b |\n|---|:-:|\n| `x|y` | \\| |\n| 1 |\nafter\n| c |\n\n| d |\n| e |\n|---|",
        "> said\n>and more\nthen **two\n> again\n***\n** odd ** `span ** in` ``` not a fence ```\n",
        "- [ ] to do\n- [x] done\n* * *\n+ plus\n\u{2022} dot\n\ttabbed\n\n\t- deep\n",
        "é\u{301}\n\u{301}combining\n👩‍👩‍👧 family\n\u{2028}separate\n\n\n\n#\n##\n### x ###\n",
        "one\r\ntwo\r\n\r\n- three\r\n```\r\ncode\r\n```\r\n",
    ]

    @Test(arguments: samples)
    func readOnItSaysWhatReadAnewItWould(source: String) {
        for step in [1, 2, 7, 40] {
            var reader = MarkdownReader()
            var scalars = String.UnicodeScalarView()
            for (i, scalar) in source.unicodeScalars.enumerated() {
                scalars.append(scalar)
                guard (i + 1).isMultiple(of: step) || i + 1 == source.unicodeScalars.count else { continue }
                let text = String(scalars)
                #expect(reader.blocks(of: text) == MarkdownBlocks.split(text))
                // What a row shows of it meanwhile is cut at its end.
                let shown = MarkdownBlocks.arriving(text)
                #expect(reader.blocks(of: shown) == MarkdownBlocks.split(shown))
            }
        }
    }

    @Test func anotherMessageIsReadAnew() {
        var reader = MarkdownReader()
        for source in Self.samples + Self.samples.reversed() {
            #expect(reader.blocks(of: source) == MarkdownBlocks.split(source))
            #expect(reader.blocks(of: source) == MarkdownBlocks.split(source))
            // The same length, and another beginning.
            let other = "x" + source.dropFirst()
            #expect(reader.blocks(of: other) == MarkdownBlocks.split(other))
            #expect(reader.blocks(of: "").isEmpty)
        }
    }

    @Test func linesMayEndAsWindowsEndsThem() {
        #expect(
            MarkdownBlocks.split("# One\r\n\r\ntwo\r\nthree\r\n") == [
                .heading("One", level: 1), .paragraph("two\nthree"),
            ])
    }

    @Test func aMarkerInCodeMarksNothing() {
        #expect(MarkdownBlocks.closed("run `a ** b` now") == "run `a ** b` now")
        #expect(MarkdownBlocks.closed("run `a ** b") == "run `a ** b`")
        // Closed from the inside out.
        #expect(MarkdownBlocks.closed("it is **bo `co") == "it is **bo `co`**")
        #expect(MarkdownBlocks.closed("`a**` is **bo") == "`a**` is **bo**")
        #expect(MarkdownBlocks.words("run `a ** b` now") == "run a ** b now")
    }
}
