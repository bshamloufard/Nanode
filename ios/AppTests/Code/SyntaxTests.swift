import Foundation
import Testing

/// How the code reader colours a file: which language it is, and what each
/// span of its text is.
@Suite("Syntax")
struct SyntaxTests {
    /// The kind of each span whose text is `word`, in order.
    func kinds(of word: String, in text: String, as language: CodeLanguage) -> [SyntaxKind] {
        let source = text as NSString
        return language.spans(in: text)
            .filter { source.substring(with: NSRange(location: $0.location, length: $0.length)) == word }
            .map(\.kind)
    }

    /// The kind of the span that covers UTF-16 offset `offset`, if one does.
    func kind(at offset: Int, in text: String, as language: CodeLanguage) -> SyntaxKind? {
        language.spans(in: text).first { $0.location <= offset && offset < $0.location + $0.length }?.kind
    }

    @Test func picksTheLanguageByName() throws {
        #expect(CodeLanguage.of(fileName: "load_test.py")?.name == "Python")
        #expect(CodeLanguage.of(fileName: "checkout-web/index.html")?.name == "HTML")
        #expect(CodeLanguage.of(fileName: "App.SWIFT")?.name == "Swift")
        #expect(CodeLanguage.of(fileName: "src/main.rs")?.name == "Rust")
        #expect(CodeLanguage.of(fileName: "Dockerfile")?.name == "Dockerfile")
        #expect(CodeLanguage.of(fileName: "Makefile")?.name == "Makefile")
        #expect(CodeLanguage.of(fileName: "README.md")?.name == "Markdown")
        #expect(CodeLanguage.of(fileName: "notes.txt") == nil)
        #expect(CodeLanguage.of(fileName: "LICENSE") == nil)
    }

    @Test func colorsPython() throws {
        let python = try #require(CodeLanguage.of(fileName: "a.py"))
        let text = """
            @dataclass
            class Result:
                \"\"\"One request.\"\"\"
                status: int = 200  # the code
                def done(self) -> bool:
                    return self.status < 400 and not None
            """
        #expect(kinds(of: "class", in: text, as: python) == [.keyword])
        #expect(kinds(of: "return", in: text, as: python) == [.keyword])
        #expect(kinds(of: "200", in: text, as: python) == [.number])
        #expect(kinds(of: "None", in: text, as: python) == [.constant])
        #expect(kinds(of: "# the code", in: text, as: python) == [.comment])
        #expect(kinds(of: "\"\"\"One request.\"\"\"", in: text, as: python) == [.string])
        let decorator = (text as NSString).range(of: "dataclass").location
        #expect(kind(at: decorator, in: text, as: python) == .meta)
        // A keyword inside a string or a comment is not a keyword.
        let quoted = "x = \"return if\"  # while"
        #expect(kinds(of: "return", in: quoted, as: python).isEmpty)
        #expect(kinds(of: "while", in: quoted, as: python).isEmpty)
    }

    @Test func colorsHTMLAndWhatItEmbeds() throws {
        let html = try #require(CodeLanguage.of(fileName: "index.html"))
        let text = """
            <!DOCTYPE html>
            <!-- the page -->
            <a href="/orders" class="nav">Orders &amp; returns</a>
            <style>.cart { gap: 12px; }</style>
            <script>const total = 0; // none yet</script>
            """
        let source = text as NSString
        func at(_ needle: String) -> SyntaxKind? {
            kind(at: source.range(of: needle).location, in: text, as: html)
        }
        #expect(at("DOCTYPE") == .meta)
        #expect(at("the page") == .comment)
        #expect(at("a href") == .tag)
        #expect(at("href") == .property)
        #expect(at("\"/orders\"") == .string)
        #expect(at("&amp;") == .constant)
        // The text between tags stays plain.
        #expect(at("Orders &amp;") == nil)
        // CSS inside <style>, JavaScript inside <script>.
        #expect(at("12px") == .number)
        #expect(at("const") == .keyword)
        #expect(at("// none yet") == .comment)
    }

    @Test func colorsSwift() throws {
        let swift = try #require(CodeLanguage.of(fileName: "a.swift"))
        let text = """
            struct Reader: View {
                let name = "Nanode" // shown
                var body: some View { Text(name).padding(4) }
            }
            """
        #expect(kinds(of: "struct", in: text, as: swift) == [.keyword])
        #expect(kinds(of: "Reader", in: text, as: swift) == [.type])
        #expect(kinds(of: "\"Nanode\"", in: text, as: swift) == [.string])
        #expect(kinds(of: "// shown", in: text, as: swift) == [.comment])
        #expect(kinds(of: "4", in: text, as: swift) == [.number])
    }

    /// Spans stay inside the text and do not overlap, whatever it holds.
    @Test func neverOverrunsBrokenText() throws {
        let texts = [
            "\"never closed",
            "/* never closed",
            "<a href=\"x",
            "<script>if (",
            "```\nno end",
            "é \u{1F600} \"ü\" // ß",
            "",
        ]
        for name in ["a.py", "a.swift", "a.html", "a.md", "a.css", "a.json", "a.sh"] {
            let language = try #require(CodeLanguage.of(fileName: name))
            for text in texts {
                let length = (text as NSString).length
                var end = 0
                for span in language.spans(in: text).sorted(by: { $0.location < $1.location }) {
                    #expect(span.length > 0)
                    #expect(span.location >= end, "\(name): overlapping spans in \(text.debugDescription)")
                    #expect(
                        span.location + span.length <= length, "\(name): span past the end of \(text.debugDescription)")
                    end = span.location + span.length
                }
            }
        }
    }
}
