import Foundation

/// What the agent thought, as plain words. A reasoning summary is
/// Markdown, often a bold heading and a paragraph under it.
nonisolated enum ThoughtWords {
    static func plain(_ text: String) -> String {
        MarkdownBlocks.words(text)
    }

    /// What it is on now, in one line: the heading of the part it is
    /// writing when it has one, else the sentence it is in.
    static func now(_ text: String) -> String? {
        let lines = text.split(whereSeparator: \.isNewline).map { $0.trimmingCharacters(in: .whitespaces) }
        if let heading = lines.last(where: { $0.count > 4 && $0.hasPrefix("**") && $0.hasSuffix("**") }) {
            return DisplayText.line(String(heading.dropFirst(2).dropLast(2)).cut(160), limit: 400)
        }
        guard let line = lines.last(where: { !$0.isEmpty }) else { return nil }
        return DisplayText.line(plain(lastSentence(line)).cut(160), limit: 400)
    }

    /// The sentence being written, or the one before it while it is only a
    /// word or two.
    private static func lastSentence(_ line: String) -> String {
        var starts = [line.startIndex]
        var previous: Character = " "
        for i in line.indices {
            if line[i] == " ", previous == "." || previous == "?" || previous == "!" {
                starts.append(line.index(after: i))
            }
            previous = line[i]
        }
        guard let start = starts.last(where: { line.distance(from: $0, to: line.endIndex) > 12 }) ?? starts.first else {
            return line
        }
        return String(line[start...])
    }
}
