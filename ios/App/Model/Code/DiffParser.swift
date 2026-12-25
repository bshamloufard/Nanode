import Foundation
import NanodeProto

/// Reads a unified diff: its files, each with the lines that changed and
/// some around them. What git writes for a machine (`index`, `---`, `+++`,
/// `@@`) is read, not shown. Pure; runs off the main actor.
nonisolated enum DiffParser {
    static func repo(_ repo: RepoDiff) -> RepoDiffState {
        RepoDiffState(
            path: repo.path.isEmpty ? "." : repo.path, base: String(repo.base.prefix(7)),
            files: parse(repo.diff).files, text: repo.diff, truncated: repo.truncated)
    }

    static func parse(_ diff: String) -> DiffState {
        var out = DiffState()
        var hunk: Hunk?

        for line in LineDiff.split(diff) {
            if let kind = hunk?.read(line) {
                out.files[out.files.count - 1].add(String(line), kind)
            } else if line.hasPrefix("diff --git ") {
                out.files.append(FileDiffState(path: pathFromGitHeader(line)))
                hunk = nil
            } else if line.hasPrefix("--- "), out.files.last.map({ !$0.lines.isEmpty }) ?? true {
                // Not git's: a file starts here.
                out.files.append(FileDiffState(path: path(line.dropFirst(4)) ?? ""))
                hunk = nil
            } else if out.files.isEmpty {
                out.preface.append(String(line))
            } else {
                let last = out.files.count - 1
                if let next = Hunk(line) {
                    hunk = next
                    if let title = next.title { out.files[last].add(title, .hunk) }
                } else if line.hasPrefix("+++ ") {
                    if let path = path(line.dropFirst(4)) { out.files[last].change.path = path }
                } else if let path = value(of: "rename from ", in: line) {
                    out.files[last].notes.append("was \(path)")
                } else if let path = value(of: "rename to ", in: line) {
                    out.files[last].change.path = path
                } else if let note = note(line) {
                    out.files[last].notes.append(note)
                }
            }
        }
        return out
    }

    /// What became of the file itself.
    private static func note(_ line: Substring) -> String? {
        if line.hasPrefix("new file mode ") { return "new" }
        if line.hasPrefix("deleted file mode ") { return "deleted" }
        if line.hasPrefix("new mode ") { return line.hasSuffix("755") ? "now executable" : "no longer executable" }
        if line.hasPrefix("Binary files ") || line == "GIT binary patch" { return "binary" }
        return nil
    }

    private static func value(of key: String, in line: Substring) -> String? {
        line.hasPrefix(key) ? String(line.dropFirst(key.count)) : nil
    }

    /// `diff --git a/x b/x` → `x` (the part after the last " b/").
    private static func pathFromGitHeader(_ line: Substring) -> String {
        let rest = line.dropFirst("diff --git ".count)
        if let range = rest.range(of: " b/", options: .backwards) { return String(rest[range.upperBound...]) }
        return String(rest)
    }

    /// `b/src/x.ts` → `src/x.ts`; `/dev/null` → nil.
    private static func path(_ text: Substring) -> String? {
        let path = text.split(separator: "\t").first ?? text
        if path == "/dev/null" { return nil }
        return String(path.hasPrefix("b/") || path.hasPrefix("a/") ? path.dropFirst(2) : path)
    }

    /// A run of a file's lines, and how many of them are still to come:
    /// what tells a line taken out ("-- a") from the next file's "--- a".
    private struct Hunk {
        /// "Line 40 · export function upload"; nil at the top of a file.
        let title: String?
        private var before: Int
        private var after: Int

        /// `@@ -38,9 +40,11 @@ export function upload`.
        init?(_ line: Substring) {
            let parts = line.split(separator: " ", maxSplits: 4)
            guard parts.count >= 4, parts[0] == "@@", parts[3] == "@@",
                let old = Self.lines(parts[1]), let new = Self.lines(parts[2])
            else { return nil }
            before = old.count
            after = new.count
            let place = parts.count > 4 ? " · \(parts[4])" : ""
            title = new.start > 1 || !place.isEmpty ? "Line \(max(new.start, 1))\(place)" : nil
        }

        /// `-38,9` → 38 and 9. Git leaves out a count of one.
        private static func lines(_ text: Substring) -> (start: Int, count: Int)? {
            let numbers = text.dropFirst().split(separator: ",").map { Int($0) }
            guard let start = numbers.first ?? nil else { return nil }
            return (start, numbers.count > 1 ? numbers[1] ?? 1 : 1)
        }

        /// How a line reads in it; nil when it is not one of its lines.
        /// More than were counted are still taken: not every diff was
        /// written by a program.
        mutating func read(_ line: Substring) -> DiffLineKind? {
            let isOver = before <= 0 && after <= 0
            switch line.utf8.first {
            case UInt8(ascii: "+") where !(isOver && line.hasPrefix("+++")):
                after -= 1
                return .added
            case UInt8(ascii: "-") where !(isOver && (line.hasPrefix("---") || line == "-- ")):
                before -= 1
                return .removed
            case UInt8(ascii: " ") where !isOver, nil where !isOver:
                before -= 1
                after -= 1
                return .context
            default:
                return nil
            }
        }
    }
}
