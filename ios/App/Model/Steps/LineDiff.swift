import Foundation

/// The lines an edit took out and put in, from the text before and after
/// it: an edit's call carries both, and no diff.
nonisolated enum LineDiff {
    /// Past this many lines on either side the middle is not matched line
    /// by line: it reads as all taken out, then all put in.
    static let matchLimit = 1_200

    /// The daemon cuts a long text and says so at its end
    /// (`…[1234 bytes cut]`): what is left is not the whole change.
    static func isCut(_ text: String) -> Bool {
        text.hasSuffix(" bytes cut]")
    }

    /// The lines added and removed; nil when the texts are not whole.
    static func counts(_ changes: [TextChange]) -> (added: Int, removed: Int)? {
        var added = 0, removed = 0
        for change in changes {
            if isCut(change.old) || isCut(change.new) { return nil }
            for line in lines(change) {
                if line.kind == .added { added += 1 } else if line.kind == .removed { removed += 1 }
            }
        }
        return (added, removed)
    }

    /// The changes as a diff's lines, a gap between one and the next.
    static func lines(_ changes: [TextChange]) -> [DiffLine] {
        var out: [DiffLine] = []
        for (index, change) in changes.enumerated() {
            if index > 0 { out.append(DiffLine(text: "⋯", kind: .hunk)) }
            out += lines(change)
        }
        return out
    }

    private static func lines(_ change: TextChange) -> [DiffLine] {
        let old = split(change.old), new = split(change.new)
        // Most edits keep the lines around what they change: those are set
        // aside first, and what is left to match is small.
        var head = 0
        while head < old.count, head < new.count, old[head] == new[head] { head += 1 }
        var tail = 0
        while tail < old.count - head, tail < new.count - head,
            old[old.count - 1 - tail] == new[new.count - 1 - tail]
        { tail += 1 }
        let before = old[head..<(old.count - tail)], after = new[head..<(new.count - tail)]

        var out = old[..<head].map { DiffLine(text: " " + $0, kind: .context) }
        if before.count > matchLimit || after.count > matchLimit {
            out += before.map { DiffLine(text: "-" + $0, kind: .removed) }
            out += after.map { DiffLine(text: "+" + $0, kind: .added) }
        } else {
            var removals = Set<Int>(), insertions = Set<Int>()
            for step in Array(after).difference(from: Array(before)) {
                switch step {
                case .remove(let offset, _, _): removals.insert(offset)
                case .insert(let offset, _, _): insertions.insert(offset)
                }
            }
            let before = Array(before), after = Array(after)
            var i = 0, j = 0
            while i < before.count || j < after.count {
                if removals.contains(i) {
                    out.append(DiffLine(text: "-" + before[i], kind: .removed))
                    i += 1
                } else if insertions.contains(j) {
                    out.append(DiffLine(text: "+" + after[j], kind: .added))
                    j += 1
                } else {
                    out.append(DiffLine(text: " " + before[i], kind: .context))
                    i += 1
                    j += 1
                }
            }
        }
        return out + old[(old.count - tail)...].map { DiffLine(text: " " + $0, kind: .context) }
    }

    /// A text's lines. A final newline ends the last line; it is not one
    /// more. Split by its bytes: as characters, the end of a Windows line
    /// is not a newline.
    static func split(_ text: String) -> [Substring] {
        if text.isEmpty { return [] }
        var lines = text.utf8.split(separator: UInt8(ascii: "\n"), omittingEmptySubsequences: false).map(Substring.init)
        if lines.last?.isEmpty == true { lines.removeLast() }
        return lines
    }
}
