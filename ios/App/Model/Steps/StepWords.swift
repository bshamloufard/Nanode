import Foundation

/// What sort of thing a step is: the glyph it carries, and where it
/// stands in the story of a stretch of work.
nonisolated enum StepKind: Sendable, Hashable {
    /// Looking: changes nothing.
    case read, search, web
    /// Changing files.
    case edit, create
    /// Any other command.
    case command
    /// The tests, the types, the linter, the build.
    case check
    /// Work that leaves the machine: a commit, a push, a pull request.
    case ship
    /// The browser or the screen, used as a person would.
    case screen
    /// A background task.
    case task
    /// Between the agent and the app: an approval, its plan.
    case note

    var isLook: Bool { self == .read || self == .search || self == .web }
    var isChange: Bool { self == .edit || self == .create }
}

/// The checks whose result is worth saying.
nonisolated enum StepCheck: Sendable, Hashable {
    case tests, types, lint, build
    /// Several of them in one command.
    case several
}

/// A step in words: verb, object, and what came of it. "Ran the tests ·
/// 241 passed", "Edited limiter.ts +38", "Searched for “promoTotal” · 12
/// matches". It says what the call asked for and what its output states,
/// and never guesses: a command it does not know is said as it was typed.
nonisolated struct StepWords: Sendable, Equatable {
    var kind: StepKind
    var verb: Verb
    /// What it was done to: "limiter.ts", "the tests". Empty when the verb
    /// says it all ("Deployed").
    var object: String
    /// The file it was about, to tell two of the same name apart.
    var path: String? = nil
    var check: StepCheck? = nil

    /// What came of it: "241 passed", "No matches", "Exit 1".
    var outcome: String? = nil
    /// The lines an edit put in and took out.
    var added = 0
    var removed = 0
    var ending = Ending.done

    enum Ending: Sendable, Hashable {
        case done
        /// It did not do what it set out to do.
        case failed
        /// It ran, and what it ran did not pass.
        case found
        case interrupted
    }

    /// It ended badly: the one thing about a step that takes a mark.
    var isTrouble: Bool { ending == .failed || ending == .found }

    /// A push, and nothing else worth telling.
    var isPush: Bool { verb.base == "push" || verb.base == "force-push" }

    init(_ kind: StepKind, _ verb: String, _ object: String = "", path: String? = nil, check: StepCheck? = nil) {
        self.init(kind, Verb(verb), object, path: path, check: check)
    }

    init(_ kind: StepKind, _ verb: Verb, _ object: String = "", path: String? = nil, check: StepCheck? = nil) {
        self.kind = kind
        self.verb = verb
        self.object = object
        self.path = path
        self.check = check
    }

    /// While it happens: "Editing limiter.ts".
    var now: String { phrase(verb.doing).sentenceStart }

    /// Once it is over: "Edited limiter.ts", "Couldn't edit limiter.ts".
    var then: String { clause.sentenceStart }

    /// `then`, to stand inside a sentence.
    var clause: String { phrase(did) }

    /// What was done, without what it was done to: "edited", "couldn't
    /// read", "was running" for what was stopped in the middle.
    var did: String {
        switch ending {
        case .done, .found: verb.did
        case .failed: "couldn't " + verb.base
        case .interrupted: "was " + verb.doing
        }
    }

    private func phrase(_ verb: String) -> String { object.isEmpty ? verb : "\(verb) \(object)" }
}

// MARK: - Reading a step

nonisolated extension StepWords {
    /// What a step is about, before what came of it. Cheap enough to ask
    /// while it runs.
    init(_ action: StepAction) {
        switch action {
        case .shell(let command, let note): self = ShellWords.read(command, note: note)
        case .startTask(let title, let command):
            let name = title ?? ShellWords.short(command)
            self.init(.task, "start", name.isEmpty ? "a task" : DisplayText.line(name.cut(60), limit: 60))
        case .readTask(let title): self.init(.task, "check", title.map { Self.said($0) } ?? "a task")
        case .stopTask(let title): self.init(.task, "stop", title.map { Self.said($0) } ?? "a task")

        case .read(let path): self.init(.read, "read", Self.name(path), path: path)
        case .list(let path): self.init(.read, "look", Self.place(path))
        case .search(let pattern, _): self.init(.search, "search", "for " + Self.quoted(pattern))
        case .find(let pattern): self.init(.search, "look", "for " + Self.quoted(pattern))
        case .edit(let path, _): self.init(.edit, "edit", Self.name(path), path: path)
        case .write(let path, _): self.init(.create, "write", Self.name(path), path: path)

        case .openPage(let url): self.init(.screen, "open", Self.address(url))
        case .page(let act): self = Self.page(act)
        case .screen(let act): self = Self.screen(act)
        case .record(starts: true, _): self.init(.screen, "record", "the screen")
        case .record(starts: false, let title):
            self.init(.screen, "save", title.map { "the recording " + Self.quoted($0) } ?? "the recording")

        case .fetch(let url): self.init(.web, "read", Self.address(url))
        case .searchWeb(let query): self.init(.web, "search", "the web for " + Self.quoted(query))

        case .updatePlan: self.init(.note, "update", "its plan")
        case .saveSetup: self.init(.note, "save", "a setup step")
        case .pullRequest(let title):
            self.init(.ship, "open", title.map { "the pull request " + Self.quoted($0) } ?? "a pull request")
        case .ask(let summary):
            self.init(.note, "ask", summary.map { "for approval: \(Self.said($0))" } ?? "for approval")
        case .startThread(let title):
            self.init(.task, "start", title.map { "the thread " + Self.quoted($0) } ?? "a thread")
        case .other(let title, _): self.init(.command, "use", Self.tool(title))
        }
        self = besideTheWork ?? self
    }

    /// The agent's notes and the logs of its tasks lie beside the work
    /// (`harness-pi.md`, Launch). They are no files of it, whichever tool
    /// they are read or written with.
    private var besideTheWork: StepWords? {
        let home = "/var/lib/nanode/"
        guard let path, path.hasPrefix(home) else { return nil }
        if path == home + "notes.md" { return StepWords(.note, kind.isChange ? "update" : "read", "its notes") }
        return path.hasPrefix(home + "tasks/") ? StepWords(.task, "check", "a task") : nil
    }

    /// A step and what came of it.
    init(_ step: StepState) {
        self.init(step.action)
        switch step.status {
        case .running: break
        case .interrupted:
            ending = .interrupted
            outcome = "Stopped"
        case .ok, .error:
            readEnding(step)
        }
    }

    private mutating func readEnding(_ step: StepState) {
        switch step.action {
        case .edit(_, let changes) where step.status == .ok && kind.isChange:
            if let counts = LineDiff.counts(changes) { (added, removed) = counts }
        case .write(_, let text) where step.status == .ok && kind.isChange:
            // A new file is all added. One written over says nothing of
            // what it replaced, so it claims no more than its length.
            let count = LineDiff.isCut(text) ? nil : LineDiff.split(text).count
            let output = (step.output ?? "").lowercased()
            if output.contains("created") || output.contains("new file") {
                verb = Verb("create")
                added = count ?? 0
            } else {
                outcome = count.map { Formats.plural(Int64($0), "line") }
            }
        default: break
        }

        let output = step.output ?? ""
        let failed = step.status == .error
        if let check {
            if let result = StepOutcome.read(check, output: output, failed: failed, truncated: step.outputTruncated) {
                outcome = result.text
                if result.bad { ending = .found }
                return
            }
        } else if kind == .search {
            // A search that finds nothing exits with 1 and is no failure.
            if failed, step.exitCode == 1, output.allSatisfy(\.isWhitespace) { outcome = "No matches"; return }
            if !failed, !step.outputTruncated { outcome = StepOutcome.matches(output) }
        }
        guard failed else { return }
        // A check or a script ran, and how it exits is its answer. Anything
        // else is something that was not done.
        let ran =
            verb.base == "run" || (verb.isTry && step.exitCode != nil)
            || check == .tests || check == .types || check == .lint
        ending = ran ? .found : .failed
        outcome = step.exitCode.map { "Exit \($0)" } ?? (ran ? "Failed" : nil)
    }

    private static func page(_ act: PageAct) -> StepWords {
        switch act {
        case .click(let element): StepWords(.screen, "click", element.map { said($0) } ?? "on the page")
        case .type(let element): StepWords(.screen, "type", element.map { "into " + said($0) } ?? "on the page")
        case .press(let key): StepWords(.screen, "press", key.map { said($0) } ?? "a key")
        case .read: StepWords(.screen, "read", "the page")
        case .script: StepWords(.screen, "run", "a script in the page")
        case .screenshot: StepWords(.screen, "take", "a screenshot")
        case .close: StepWords(.screen, "close", "the browser")
        }
    }

    private static func screen(_ act: ScreenAct) -> StepWords {
        switch act {
        case .look: StepWords(.screen, "look", "at the screen")
        case .click: StepWords(.screen, "click", "on the screen")
        case .move: StepWords(.screen, "move", "the pointer")
        case .scroll: StepWords(.screen, "scroll", "the screen")
        case .drag: StepWords(.screen, Verb(base: "drag", doing: "dragging", did: "dragged"), "on the screen")
        case .type: StepWords(.screen, "type", "on the screen")
        case .press(let key): StepWords(.screen, "press", key.map { said($0) } ?? "a key")
        case .read: StepWords(.screen, "read", "the screen")
        }
    }
}

// MARK: - Names

nonisolated extension StepWords {
    /// A file by its name: the folder it is in is one tap away.
    static func name(_ path: String) -> String {
        let trimmed = path.hasSuffix("/") ? path.dropLast() : Substring(path)
        let last = trimmed.split(separator: "/").last ?? trimmed
        return DisplayText.name(last.isEmpty ? path : String(last), limit: 60)
    }

    /// The folder a file is in, as much of it as tells two of the same
    /// name apart: "src/auth". That the machine keeps every project under
    /// `/workspace` tells nothing.
    static func folder(of path: String) -> String {
        let folders = path.split(separator: "/").dropLast().drop { $0 == "workspace" }
        return DisplayText.name(folders.suffix(2).joined(separator: "/"), limit: 60)
    }

    /// A folder looked into: "in auth", or the project itself.
    static func place(_ path: String) -> String {
        let name = name(path)
        return name.isEmpty || name == "." || name == "/" || name == "workspace" ? "through the files" : "in \(name)"
    }

    /// An address without what every address has: "localhost:3000/login".
    static func address(_ url: String) -> String {
        var text = Substring(url)
        for prefix in ["https://", "http://", "www."] where text.hasPrefix(prefix) {
            text = text.dropFirst(prefix.count)
        }
        if let query = text.firstIndex(where: { $0 == "?" || $0 == "#" }) { text = text[..<query] }
        if text.hasSuffix("/") { text = text.dropLast() }
        return DisplayText.name(String(text).cut(48), limit: 60)
    }

    /// A tool this build does not know, by its name. One from a connected
    /// server comes as "mcp__linear__get_issue": "Linear (get issue)".
    static func tool(_ name: String) -> String {
        let parts = name.components(separatedBy: "__")
        guard parts.count >= 3, parts[0] == "mcp" else { return said(name) }
        let act = parts[2...].joined(separator: " ").replacingOccurrences(of: "_", with: " ")
        return said("\(parts[1].replacingOccurrences(of: "_", with: " ").sentenceStart) (\(act))")
    }

    /// Something looked for, or a title: in quotes, on one line, short.
    static func quoted(_ text: String) -> String { "“\(said(text, limit: 36))”" }

    /// The agent's own words, on one line and short.
    static func said(_ text: String, limit: Int = 48) -> String {
        let line = text.split(whereSeparator: \.isNewline).first.map(String.init) ?? ""
        return DisplayText.line(line.trimmingCharacters(in: .whitespaces).cut(limit), limit: limit * 2)
    }
}
