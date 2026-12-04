import Foundation
import NanodeProto

/// Reads a unified diff (`GET …/diff`) into lines to draw and per-file
/// counts of lines added and removed. Pure; runs off the main actor.
nonisolated enum DiffParser {
    static func repo(_ repo: RepoDiff) -> RepoDiffState {
        let (lines, files) = parse(repo.diff)
        return RepoDiffState(
            path: repo.path.isEmpty ? "." : repo.path, base: String(repo.base.prefix(7)),
            files: files, lines: lines, truncated: repo.truncated)
    }

    /// The files of every repository, named with the repository's
    /// directory when there is more than one.
    static func changedFiles(_ repos: [RepoDiffState]) -> [FileChangeState] {
        repos.flatMap { repo in
            repo.files.map { file in
                repos.count > 1 ? FileChangeState(path: "\(repo.path)/\(file.path)", added: file.added, removed: file.removed) : file
            }
        }
    }

    static func parse(_ diff: String) -> (lines: [DiffLine], files: [FileChangeState]) {
        var lines: [DiffLine] = []
        var files: [FileChangeState] = []
        var current: FileChangeState?
        var inHunk = false
        var index = 0

        func finish() {
            if let file = current { files.append(file) }
            current = nil
        }

        diff.enumerateLines { text, _ in
            let kind: DiffLineKind
            if text.hasPrefix("diff --git ") {
                finish()
                inHunk = false
                current = FileChangeState(path: pathFromGitHeader(text), added: 0, removed: 0)
                kind = .header
            } else if text.hasPrefix("@@") {
                inHunk = true
                kind = .hunk
            } else if inHunk && text.hasPrefix("+") {
                current?.added += 1
                kind = .added
            } else if inHunk && text.hasPrefix("-") {
                current?.removed += 1
                kind = .removed
            } else if inHunk && (text.hasPrefix(" ") || text.hasPrefix("\\") || text.isEmpty) {
                kind = .context
            } else {
                // Lines between a file's header and its first hunk.
                inHunk = false
                if text.hasPrefix("+++ "), let path = strippedPath(String(text.dropFirst(4))) {
                    current?.path = path
                } else if text.hasPrefix("rename to ") {
                    current?.path = String(text.dropFirst("rename to ".count))
                }
                kind = .header
            }
            lines.append(DiffLine(id: index, text: text, kind: kind))
            index += 1
        }
        finish()
        return (lines, files)
    }

    /// `diff --git a/x b/x` → `x` (the part after the last " b/").
    private static func pathFromGitHeader(_ line: String) -> String {
        let rest = line.dropFirst("diff --git ".count)
        if let range = rest.range(of: " b/", options: .backwards) { return String(rest[range.upperBound...]) }
        return String(rest)
    }

    /// `b/src/x.ts` → `src/x.ts`; `/dev/null` → nil.
    private static func strippedPath(_ path: String) -> String? {
        let trimmed = path.split(separator: "\t").first.map(String.init) ?? path
        if trimmed == "/dev/null" { return nil }
        if trimmed.hasPrefix("b/") || trimmed.hasPrefix("a/") { return String(trimmed.dropFirst(2)) }
        return trimmed
    }
}
