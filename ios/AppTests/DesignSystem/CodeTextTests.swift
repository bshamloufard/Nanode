import SwiftUI
import Testing
import UIKit

/// The reader's text: how it is coloured, and what happens to it as a
/// command prints more.
@MainActor
@Suite struct CodeTextTests {
    @Test func everyColourIsWhatItsKindSays() {
        for kind in SyntaxKind.allCases {
            #expect(CodePalette.ink(kind) == UIColor(CodePalette.color(kind)), "\(kind)")
        }
        for tone in CodeTone.allCases {
            #expect(CodePalette.ink(tone) == UIColor(tone.foreground), "\(tone)")
            #expect(CodePalette.sign(tone) == tone.sign.map { UIColor($0) }, "\(tone)")
        }
        #expect(CodePalette.ansi == TerminalPalette.ansi.map { UIColor($0) })
    }

    private static let printed = """
        \u{1B}[32m✓\u{1B}[0m builds the café page
            at line 40, which goes on for so long that on a phone it has to wrap onto a second line and a third
        \u{1B}[1;31mError:\u{1B}[0m 👩‍👩‍👧 nothing here
        \tindented by a tab

        done 100%
        """

    /// What a page of commands shows, one step after the other.
    private static var steps: [[CodeRun]] {
        let first = CodeRun(command: "npm test\n  --watch", output: printed)
        var steps: [[CodeRun]] = [[], [CodeRun(command: "npm test\n  --watch", output: "")]]
        // Piece by piece, cut anywhere, an escape too.
        let characters = Array(printed.unicodeScalars)
        for end in stride(from: 1, through: characters.count, by: 3) {
            var text = String.UnicodeScalarView()
            text.append(contentsOf: characters[..<end])
            steps.append([CodeRun(command: first.command, output: String(text))])
        }
        steps += [
            [first],
            // A line written over, and then in colour.
            [CodeRun(command: first.command, output: printed + "\rdone 200%")],
            [CodeRun(command: first.command, output: printed + "\r\u{1B}[33mdone\u{1B}[0m 200%")],
            // The same words, no longer in colour from the first line on.
            [CodeRun(command: first.command, output: printed.replacingOccurrences(of: "\u{1B}[32m", with: ""))],
            [first, CodeRun(command: "ls", output: "")],
            [first, CodeRun(command: "ls", output: "a\nb\n")],
            // The oldest is dropped.
            [CodeRun(command: "ls", output: "a\nb\n")],
            [CodeRun(command: "ls", output: "a\nb\n\n\nc")],
            [],
        ]
        return steps
    }

    private func view(_ metrics: CodeMetrics) -> CodeTextView {
        let view = CodeTextView()
        view.frame = CGRect(x: 0, y: 0, width: 402, height: 400)
        return view
    }

    /// What is added to stands as if the whole had been set anew.
    @Test func moreOfACommandIsSetAsTheWholeWouldBe() {
        for look in [CodeLook.behind, .page] {
            let metrics = CodeMetrics(look, traits: .current), grown = view(metrics), whole = view(metrics)
            var kept = 0
            var last: CodeDocument?
            for step in Self.steps {
                let document = CodeDocument(step)
                kept += last.map(document.linesKept) ?? 0
                last = document
                for view in [grown, whole] {
                    view.textContainerInset = metrics.inset(document)
                    if view === grown {
                        view.show(document, metrics: metrics)
                    } else {
                        // As it was: all of it, each time.
                        (view.layoutManager as? CodeLayoutManager)?.document = document
                        view.attributedText = metrics.attributed(document)
                    }
                    view.layoutIfNeeded()
                    view.layoutManager.ensureLayout(for: view.textContainer)
                }
                #expect(grown.textStorage.isEqual(to: whole.textStorage), "\(step)")
                let used = (
                    grown.layoutManager.usedRect(for: grown.textContainer),
                    whole.layoutManager.usedRect(for: whole.textContainer)
                )
                // With no text at all, which no page shows, nothing is drawn
                // and only the indent of what might be typed can differ.
                #expect(document.text.isEmpty ? used.0.size == used.1.size : used.0 == used.1, "\(step)")
                // The empty line at the end, where there is one.
                if document.text.hasSuffix("\n") {
                    #expect(
                        grown.layoutManager.extraLineFragmentUsedRect == whole.layoutManager.extraLineFragmentUsedRect,
                        "\(step)")
                }
                grown.scrollToEnd()
                whole.scrollToEnd()
                #expect(grown.contentSize == whole.contentSize && grown.contentOffset == whole.contentOffset, "\(step)")
                #expect(picture(grown) == picture(whole), "\(step)")
            }
            #expect(kept > 100, "nothing was kept")
        }
    }

    private func picture(_ view: UIView) -> Data? {
        let format = UIGraphicsImageRendererFormat()
        (format.scale, format.preferredRange) = (2, .standard)
        return UIGraphicsImageRenderer(bounds: view.bounds, format: format).image {
            view.layer.render(in: $0.cgContext)
        }.pngData()
    }

    /// Who reads further up stays there, and so does what they selected.
    @Test func moreOfItMovesNoOne() {
        let metrics = CodeMetrics(.behind, traits: .current), view = view(metrics)
        func document(_ lines: Int) -> CodeDocument {
            CodeDocument([CodeRun(command: "make", output: (0..<lines).map { "line \($0)\n" }.joined())])
        }
        view.show(document(200), metrics: metrics)
        view.scrollToEnd()
        view.contentOffset.y = 900
        view.selectedRange = NSRange(location: 400, length: 20)
        view.show(document(240), metrics: metrics)
        view.layoutIfNeeded()
        #expect(view.contentOffset.y == 900 && view.selectedRange == NSRange(location: 400, length: 20))
    }

    /// Larger type sets all of it again.
    @Test func largerTypeIsForAllOfIt() {
        let document = CodeDocument([CodeRun(command: "ls", output: Self.printed)])
        let large = CodeMetrics(.behind, traits: UITraitCollection(preferredContentSizeCategory: .accessibilityLarge))
        let grown = view(large), fresh = view(large)
        grown.show(document, metrics: CodeMetrics(.behind, traits: .current))
        grown.show(document, metrics: large)
        fresh.show(document, metrics: large)
        #expect(grown.textStorage.isEqual(to: fresh.textStorage))
    }

    /// So it need not be measured as it is drawn.
    @Test func aNumberIsAsWideAsItsDigits() {
        for look in [CodeLook.behind, .page] {
            for category in [UIContentSizeCategory.small, .large, .extraLarge, .accessibilityLarge] {
                let metrics = CodeMetrics(look, traits: UITraitCollection(preferredContentSizeCategory: category))
                for number in Array(0...1_100) + [9_999, 10_000, 12_345, 98_765, 123_456, 1_048_576] {
                    let width = ("\(number)" as NSString).size(withAttributes: metrics.numberAttributes).width
                    #expect(metrics.numberWidth("\(number)") == width, "\(number) in \(category.rawValue)")
                }
            }
        }
    }
}
