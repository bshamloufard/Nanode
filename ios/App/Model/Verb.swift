import Foundation

/// A verb in the two forms the story of a thread is told in: what the
/// agent is doing ("editing") and what it did ("edited").
nonisolated struct Verb: Sendable, Hashable {
    /// "edit".
    var base: String
    var doing: String
    var did: String

    init(base: String, doing: String, did: String) {
        self.base = base
        self.doing = doing
        self.did = did
    }

    init(_ base: String) {
        if let (doing, did) = Self.irregular[base] {
            self.init(base: base, doing: doing, did: did)
        } else if base.hasSuffix("e"), !base.hasSuffix("ee") {
            self.init(base: base, doing: base.dropLast() + "ing", did: base + "d")
        } else if base.hasSuffix("y"), let before = base.dropLast().last, !"aeiou".contains(before) {
            self.init(base: base, doing: base + "ing", did: base.dropLast() + "ied")
        } else {
            self.init(base: base, doing: base + "ing", did: base + "ed")
        }
    }

    /// The verb a word is, when it is one an agent starts a note with
    /// ("Run auth tests"). Any other word is left alone: putting a noun in
    /// the past makes nonsense.
    static func known(_ word: some StringProtocol) -> Verb? {
        let word = word.lowercased()
        return irregular[word] != nil || regular.contains(word) ? Verb(word) : nil
    }

    /// Done whatever comes of it: a check that says no was made all the
    /// same, and a bug that shows itself was reproduced. Any other verb was
    /// not done when its command exits badly.
    var isTry: Bool { Self.tries.contains(base) }

    private static let tries: Set<String> = [
        "benchmark", "check", "compare", "debug", "diff", "evaluate", "examine", "execute", "inspect", "investigate",
        "lint", "measure", "monitor", "probe", "profile", "reproduce", "rerun", "retry", "review", "run", "scan",
        "see", "simulate", "smoke-test", "test", "time", "trace", "try", "typecheck", "wait", "watch",
    ]

    private static let irregular: [String: (String, String)] = [
        "run": ("running", "ran"), "rerun": ("rerunning", "reran"), "read": ("reading", "read"),
        "write": ("writing", "wrote"), "rewrite": ("rewriting", "rewrote"), "build": ("building", "built"),
        "rebuild": ("rebuilding", "rebuilt"), "find": ("finding", "found"), "make": ("making", "made"),
        "get": ("getting", "got"), "set": ("setting", "set"), "reset": ("resetting", "reset"),
        "put": ("putting", "put"), "cut": ("cutting", "cut"), "split": ("splitting", "split"),
        "take": ("taking", "took"), "send": ("sending", "sent"), "show": ("showing", "showed"),
        "see": ("seeing", "saw"), "undo": ("undoing", "undid"), "redo": ("redoing", "redid"),
        "commit": ("committing", "committed"), "submit": ("submitting", "submitted"),
        "stop": ("stopping", "stopped"), "drop": ("dropping", "dropped"), "plan": ("planning", "planned"),
        "scan": ("scanning", "scanned"), "map": ("mapping", "mapped"), "trim": ("trimming", "trimmed"),
        "strip": ("stripping", "stripped"), "swap": ("swapping", "swapped"), "skip": ("skipping", "skipped"),
        "debug": ("debugging", "debugged"), "log": ("logging", "logged"), "tag": ("tagging", "tagged"),
        "grep": ("grepping", "grepped"), "unzip": ("unzipping", "unzipped"), "zip": ("zipping", "zipped"),
        "dig": ("digging", "dug"), "sync": ("syncing", "synced"), "try": ("trying", "tried"),
    ]

    private static let regular: Set<String> = [
        "add", "analyze", "append", "apply", "archive", "ask", "back", "benchmark", "bump", "calculate", "call",
        "capture", "change", "check", "clean", "clear", "clone", "close", "collect", "compare", "compile",
        "compress", "compute", "configure", "confirm", "connect", "convert", "copy", "count", "create", "decode",
        "delete", "deploy", "detect", "determine", "diff", "disable", "display", "download", "dump", "edit",
        "enable", "ensure", "evaluate", "examine", "execute", "explore", "export", "extract", "fetch", "filter",
        "fix", "format", "generate", "identify", "import", "inspect", "install", "investigate", "kill", "launch",
        "lint", "list", "load", "locate", "look", "measure", "merge", "migrate", "monitor", "move", "open",
        "parse", "patch", "preview", "print", "probe", "profile", "publish", "pull", "push", "query", "rebase",
        "record", "refresh", "regenerate", "register", "reinstall", "reload", "remove", "rename", "render",
        "reopen", "replace", "reproduce", "request", "restart", "restore", "retry", "reveal", "revert", "review",
        "sample", "save", "search", "seed", "simulate", "smoke-test", "sort", "stage", "start", "stash",
        "summarize", "switch", "tail", "test", "time", "trace", "trigger", "typecheck", "unpack", "update",
        "upgrade", "upload", "validate", "verify", "view", "visit", "wait", "watch", "wipe",
    ]
}

nonisolated extension String {
    /// The first letter raised, the rest as it is ("edited a.ts" → "Edited a.ts").
    var sentenceStart: String { prefix(1).uppercased() + dropFirst() }
    /// The other way round ("Exit 1" → "exit 1").
    var sentenceMiddle: String { prefix(1).lowercased() + dropFirst() }
}
