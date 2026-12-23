import Foundation

/// A stretch of work as a person would tell it: one sentence that says
/// what was done and what came of it ("Edited limiter.ts, ran the tests ·
/// 241 passed"), and under it the beats it is made of.
///
/// The sentence tells things in the order they ended, so a result never
/// reads as if it came after something it did not: tests that failed
/// before an edit are "Ran the tests (2 failed), edited limiter.ts".
nonisolated struct WorkStory: Sendable, Equatable {
    var sentence: String
    /// What came of the last thing the sentence says.
    var outcome: String?
    /// The lines all its edits put in and took out.
    var added = 0
    var removed = 0
    /// It ended badly, and nothing in it has put that right.
    var isTrouble = false
    var beats: [WorkBeat]

    /// `words` reads a step; a caller that holds the words already gives them.
    /// `isRun`: all the work of a run, told from its end: what was changed
    /// comes first, and the last check speaks for them all.
    init(_ work: WorkState, isRun: Bool = false, words: (StepState) -> StepWords = { StepWords($0) }) {
        let told = work.parts.enumerated().map { index, part in
            if case .step(let step) = part { return ToldPart(index: index, part: part, words: words(step)) }
            return ToldPart(index: index, part: part, words: nil)
        }
        beats = WorkBeat.beats(told)
        let steps = told.filter { $0.words != nil }
        for step in steps {
            added += step.words?.added ?? 0
            removed += step.words?.removed ?? 0
        }
        guard !steps.isEmpty else {
            sentence = Self.thought(work.parts)
            return
        }
        isTrouble = Self.endsBadly(steps)
        let clauses = isRun ? Self.summary(steps) : Self.clauses(steps)
        outcome = clauses.last?.outcome
        sentence = clauses.enumerated().map { index, clause in
            // Away from the end, only a check's result is worth the words.
            guard index < clauses.count - 1, clause.sort == .check, let outcome = clause.outcome else { return clause.text }
            return "\(clause.text) (\(outcome))"
        }.joined(separator: ", ").sentenceStart
    }

    private static func thought(_ parts: [WorkPart]) -> String {
        let time = parts.reduce(Int64(0)) { sum, part in
            if case .thought(let thought) = part { return sum + (thought.durationMs ?? 0) }
            return sum
        }
        return Formats.elapsed(time).map { "Thought for \($0)" } ?? "Thought"
    }
}

/// One line of an open stretch of work.
nonisolated struct WorkBeat: Identifiable, Sendable, Equatable {
    enum Kind: Sendable, Hashable {
        case thought
        case step(StepKind)
    }

    /// Its first part's id: a beat that takes in the next step stays itself.
    var id: String
    var kind: Kind
    /// "Edited limiter.ts", or what the agent thought.
    var text: String
    var outcome: String? = nil
    var added = 0
    var removed = 0
    /// How long it took, when that is worth knowing.
    var time: String? = nil
    var isTrouble = false
    /// What it tells, and what opens when it is tapped.
    var parts: [WorkPart]
    /// The beats folded into this one, which unfolds instead of opening.
    var members: [WorkBeat] = []

    /// The beats that open: itself, or the ones inside it.
    var leaves: [WorkBeat] { members.isEmpty ? [self] : members }
}

nonisolated extension [WorkBeat] {
    /// Every beat that opens, in order: what the step sheet pages through.
    var leaves: [WorkBeat] { flatMap(\.leaves) }

    /// The beat that tells a part.
    func leaf(telling partID: String) -> WorkBeat? {
        leaves.first { $0.parts.contains { $0.id == partID } }
    }
}

// MARK: - A part and its words

/// A part read once: the beats and the sentence are both made from it.
private nonisolated struct ToldPart {
    var index: Int
    var part: WorkPart
    /// Nil for a thought.
    var words: StepWords?

    var isLook: Bool { words.map { $0.kind.isLook && !$0.isTrouble } ?? false }

    /// The agent works the screen itself, not a page in the browser.
    var isScreen: Bool {
        guard case .step(let step) = part else { return false }
        switch step.action {
        case .screen, .record: return true
        default: return false
        }
    }

    /// The address it opens in the browser.
    var page: String? {
        if case .step(let step) = part, case .openPage = step.action { words?.object } else { nil }
    }
}

// MARK: - Beats

private nonisolated extension WorkBeat {
    /// Looking around is one beat, however many files it took; so are a
    /// file's edits in a row, and a long stretch in the browser. What ended
    /// badly always stands alone.
    static func beats(_ parts: [ToldPart]) -> [WorkBeat] {
        var beats: [WorkBeat] = []
        var start = 0
        while start < parts.count {
            let key = Run(parts[start])
            var end = start + 1
            while let current = key, end < parts.count, Run(parts[end]) == current { end += 1 }
            beats += told(Array(parts[start..<end]), as: key)
            start = end
        }
        return beats
    }

    /// What makes one step go on from the one before it.
    private enum Run: Equatable {
        case look
        case screen
        case file(String)
        case again(String)

        init?(_ part: ToldPart) {
            guard let words = part.words, !words.isTrouble, words.ending == .done else { return nil }
            if words.kind.isLook { self = .look; return }
            if words.kind == .screen { self = .screen; return }
            if words.kind.isChange, let path = words.path { self = .file(path); return }
            if words.kind == .task || words.kind == .note { self = .again(words.then); return }
            return nil
        }
    }

    private static func told(_ parts: [ToldPart], as run: Run?) -> [WorkBeat] {
        guard parts.count > 1, let run else { return parts.map(WorkBeat.init) }
        var beat = WorkBeat(parts[0])
        switch run {
        case .look:
            beat.text = WorkStory.looked(parts).sentenceStart
            beat.outcome = nil
            beat.time = nil
            beat.parts = parts.map(\.part)
            beat.members = parts.map(WorkBeat.init).map(\.asMember)
        case .screen:
            // A step or two say more than "used the browser" does.
            guard parts.count > 3 else { return parts.map(WorkBeat.init) }
            beat.text = WorkStory.used(parts).sentenceStart
            beat.outcome = Formats.plural(Int64(parts.count), "step")
            beat.time = nil
            beat.parts = parts.map(\.part)
            beat.members = parts.map(WorkBeat.init).map(\.asMember)
        case .file:
            // One page with everything that changed in it.
            beat.parts = parts.map(\.part)
            beat.outcome = nil
            beat.added = parts.reduce(0) { $0 + ($1.words?.added ?? 0) }
            beat.removed = parts.reduce(0) { $0 + ($1.words?.removed ?? 0) }
        case .again:
            beat.parts = parts.map(\.part)
            beat.outcome = WorkStory.times(parts.count)
        }
        return [beat]
    }

    init(_ told: ToldPart) {
        switch told.part {
        case .thought(let thought):
            self.init(id: thought.id, kind: .thought, text: ThoughtWords.plain(thought.text),
                      time: thought.durationMs.flatMap(Formats.elapsed), parts: [told.part])
        case .step(let step):
            let words = told.words ?? StepWords(step)
            self.init(id: step.id, kind: .step(words.kind), text: words.then, outcome: words.outcome,
                      added: words.added, removed: words.removed,
                      time: step.durationMs.flatMap(Formats.elapsed), isTrouble: words.isTrouble, parts: [told.part])
        }
    }

    /// Its place inside another beat, whose id is its first member's.
    var asMember: WorkBeat {
        var member = self
        member.id = "in:" + id
        return member
    }
}

// MARK: - The sentence

private nonisolated struct Clause {
    /// What it tells, the first to be left out when there is too much to
    /// say first.
    enum Sort: Int { case look, note, command, task, screen, change, check, ship }

    var sort: Sort
    var text: String
    /// Where its last step stands: things are told in the order they ended.
    var at: Int
    var outcome: String? = nil
}

private nonisolated extension WorkStory {
    /// More than this is a list, not a sentence.
    static let most = 3

    static func clauses(_ steps: [ToldPart]) -> [Clause] {
        func of(_ kinds: StepKind...) -> [ToldPart] { steps.filter { kinds.contains($0.words?.kind ?? .note) } }
        var told: [Clause] = []
        told += changes(of(.edit, .create))
        told += checks(of(.check))
        told += ships(of(.ship))
        told += commands(of(.command))
        told += tasks(of(.task))
        told += screens(of(.screen))
        told.sort { $0.at < $1.at }

        // Looking around comes first whenever it happened: it is what the
        // rest was done from.
        let looks = steps.filter(\.isLook)
        if let file = onlyFile(looks), file == onlyFile(of(.edit)), of(.create).isEmpty,
           let edit = told.firstIndex(where: { $0.sort == .change && $0.text.hasPrefix("edited") }) {
            told[edit].text = "read and " + told[edit].text
        } else if !looks.isEmpty {
            told.insert(Clause(sort: .look, text: looked(looks), at: -1,
                               outcome: looks.count == 1 ? looks[0].words?.outcome : nil), at: 0)
        }
        if told.isEmpty, let last = steps.last, let words = last.words {
            return [Clause(sort: .note, text: words.clause, at: 0, outcome: words.outcome)]
        }
        while told.count > most,
              let least = told.indices.min(by: { told[$0].sort.rawValue < told[$1].sort.rawValue }) {
            told.remove(at: least)
        }
        return told
    }

    /// A run in a sentence.
    static func summary(_ steps: [ToldPart]) -> [Clause] {
        let checks = steps.filter { $0.words?.kind == .check }
        // Once something was changed, what was read for it goes without saying.
        let changed = steps.contains { $0.words?.kind.isChange == true && $0.words?.isTrouble == false }
        var told = clauses(steps.filter { step in
            if step.words?.kind == .check { return step.index == checks.last?.index }
            return !changed || !step.isLook
        })
        if let change = told.firstIndex(where: { $0.sort == .change }) { told.insert(told.remove(at: change), at: 0) }
        return told
    }

    /// The one file all of these were about.
    private static func onlyFile(_ steps: [ToldPart]) -> String? {
        guard let path = steps.first?.words?.path, steps.allSatisfy({ $0.words?.path == path }) else { return nil }
        return path
    }

    /// Tests or a push that did not pass, with no change after them; or
    /// whatever was done last, if it failed.
    static func endsBadly(_ steps: [ToldPart]) -> Bool {
        let acts = steps.filter { !($0.words?.kind.isLook ?? true) && $0.words?.kind != .note }
        if (acts.last ?? steps.last)?.words?.isTrouble == true { return true }
        let change = acts.last { $0.words?.kind.isChange == true && $0.words?.isTrouble == false }?.index ?? -1
        return lastOfEach(acts.filter { $0.words?.kind == .check || $0.words?.kind == .ship }).contains {
            $0.index > change && $0.words?.isTrouble == true
        }
    }

    // MARK: What each sort of step says

    /// "read limiter.ts and routes.ts", "looked through 6 files", "searched the code".
    static func looked(_ steps: [ToldPart]) -> String {
        var files: [String] = []
        for case let path? in steps.map({ $0.words?.path }) where !files.contains(path) { files.append(path) }
        let others = steps.filter { $0.words?.path == nil }.compactMap(\.words)
        let searches = others.filter { $0.kind == .search }
        let web = others.filter { $0.kind == .web }

        if files.count > 2 {
            return searches.isEmpty ? "read \(files.count) files" : "looked through \(files.count) files"
        }
        // Two names are enough for a line.
        if files.count == 2 { return "read \(StepWords.name(files[0])) and \(StepWords.name(files[1]))" }
        var said: [String] = []
        if let file = files.first { said.append("read " + StepWords.name(file)) }
        if searches.count > 1 { said.append("searched the code") } else if let one = searches.first { said.append(one.clause) }
        if web.count > 1 { said.append("looked on the web") } else if let one = web.first { said.append(one.clause) }
        if said.isEmpty {
            // Only folders, the machine, what changed.
            let texts = distinct(others.map(\.clause))
            return texts.count > 2 ? "looked around" : texts.joined(separator: " and ")
        }
        return said.prefix(2).joined(separator: " and ")
    }

    /// "edited limiter.ts and created limiter.test.ts", "changed 5 files".
    private static func changes(_ steps: [ToldPart]) -> [Clause] {
        guard let last = steps.last else { return [] }
        // Each file once. An edit that failed and was made again is an edit.
        var files: [(key: String, verb: String, words: StepWords)] = []
        for step in steps {
            guard let words = step.words, words.ending == .done else { continue }
            let key = words.path ?? words.then
            if let i = files.firstIndex(where: { $0.key == key }) {
                // Created, then edited: created.
                if files[i].verb != "create" { files[i] = (key, words.verb.base, words) }
            } else {
                files.append((key, words.verb.base, words))
            }
        }
        guard !files.isEmpty else {
            return [Clause(sort: .change, text: last.words?.clause ?? "", at: last.index, outcome: last.words?.outcome)]
        }
        let at = steps.last { $0.words?.ending == .done }?.index ?? last.index
        if files.count > 2 {
            let verbs = Set(files.map(\.verb))
            let verb = verbs == ["create"] ? "created" : verbs == ["edit"] ? "edited" : "changed"
            return [Clause(sort: .change, text: "\(verb) \(files.count) files", at: at)]
        }
        if files.count == 2, files[0].verb == files[1].verb, files[0].words.path != nil, files[1].words.path != nil {
            return [Clause(sort: .change, text: "\(files[0].words.clause) and \(files[1].words.object)", at: at)]
        }
        return [Clause(sort: .change, text: files.map(\.words.clause).joined(separator: " and "), at: at,
                       outcome: files.count == 1 ? files[0].words.outcome : nil)]
    }

    /// "ran the tests twice", "checked types". The result is the last one's.
    private static func checks(_ steps: [ToldPart]) -> [Clause] {
        let last = lastOfEach(steps)
        if last.count > 2, let end = last.last {
            let telling = last.last { $0.words?.isTrouble == true } ?? last.last { $0.words?.check == .tests }
            return [Clause(sort: .check, text: "ran the checks", at: end.index, outcome: telling?.words?.outcome)]
        }
        return last.compactMap { step in
            guard let words = step.words else { return nil }
            let count = steps.filter { $0.words?.check == words.check }.count
            let again = count > 1 && words.ending != .interrupted ? " " + times(count) : ""
            return Clause(sort: .check, text: words.clause + again, at: step.index, outcome: words.outcome)
        }
    }

    /// "committed “Make the limiter atomic” and pushed main".
    private static func ships(_ steps: [ToldPart]) -> [Clause] {
        guard let last = steps.last else { return [] }
        let commits = steps.filter { $0.words?.verb.base == "commit" && $0.words?.ending == .done }
        var said: [String] = []
        for step in steps {
            guard let words = step.words else { continue }
            if commits.count > 1, words.verb.base == "commit", words.ending == .done {
                let text = "made \(commits.count) commits"
                if !said.contains(text) { said.append(text) }
            } else if !words.isTrouble || step.index == last.index, !said.contains(words.clause) {
                said.append(words.clause)
            }
        }
        let join = last.words?.isTrouble == true ? " but " : " and "
        return [Clause(sort: .ship, text: said.suffix(2).joined(separator: join), at: last.index,
                       outcome: last.words?.outcome)]
    }

    /// "installed packages, seeded the database", "ran 5 commands".
    private static func commands(_ steps: [ToldPart]) -> [Clause] {
        // What failed along the way is in the beats; here only if it is
        // how it ended.
        let kept = steps.filter { $0.words?.isTrouble == false || $0.index == steps.last?.index }
        guard let last = kept.last else { return [] }
        let said = distinct(kept.compactMap { $0.words?.clause })
        let text = said.count > 2 ? "ran \(steps.count) commands" : said.joined(separator: ", ")
        return [Clause(sort: .command, text: text, at: last.index, outcome: said.count > 2 ? nil : last.words?.outcome)]
    }

    /// "started Dev server and End-to-end tests", "started 3 tasks".
    private static func tasks(_ steps: [ToldPart]) -> [Clause] {
        var acts: [(act: String, objects: [String], last: ToldPart)] = []
        for step in steps {
            guard let words = step.words else { continue }
            if let i = acts.firstIndex(where: { $0.act == words.did }) {
                if !acts[i].objects.contains(words.object) { acts[i].objects.append(words.object) }
                acts[i].last = step
            } else {
                acts.append((words.did, [words.object], step))
            }
        }
        return acts.map { act, objects, last in
            let what = objects.count > 2 ? "\(objects.count) tasks" : objects.joined(separator: " and ")
            return Clause(sort: .task, text: "\(act) \(what)", at: last.index,
                          outcome: objects.count == 1 ? last.words?.outcome : nil)
        }
    }

    private static func screens(_ steps: [ToldPart]) -> [Clause] {
        guard let last = steps.last else { return [] }
        let text = steps.count > 2 ? used(steps) : steps.compactMap { $0.words?.clause }.joined(separator: " and ")
        return [Clause(sort: .screen, text: text, at: last.index, outcome: steps.count > 2 ? nil : last.words?.outcome)]
    }

    /// "used localhost:3000/login in the browser", "used the screen".
    static func used(_ steps: [ToldPart]) -> String {
        let pages = distinct(steps.compactMap(\.page))
        if let first = pages.first {
            return "used \(pages.count > 1 ? "\(pages.count) pages" : first) in the browser"
        }
        return steps.contains(where: \.isScreen) ? "used the screen" : "used the browser"
    }

    static func times(_ count: Int) -> String { count == 2 ? "twice" : "\(count) times" }

    /// The last step of each check or ship, in order.
    private static func lastOfEach(_ steps: [ToldPart]) -> [ToldPart] {
        var last: [ToldPart] = []
        for step in steps.reversed() {
            let same = last.contains { kept in
                step.words?.kind == .check ? kept.words?.check == step.words?.check : kept.words?.verb == step.words?.verb
            }
            if !same { last.append(step) }
        }
        return last.reversed()
    }

    private static func distinct(_ texts: [String]) -> [String] {
        var seen = Set<String>()
        return texts.filter { seen.insert($0).inserted }
    }
}

// MARK: - Reading as it grows

/// Reads the story of one stretch of work, again each time a step is
/// added. A step that is over never changes, so each is read once.
nonisolated final class WorkReader {
    private let isRun: Bool
    private var words: [String: StepWords] = [:]
    private var last: (work: WorkState, story: WorkStory)?

    init(isRun: Bool = false) { self.isRun = isRun }

    func story(of work: WorkState) -> WorkStory {
        if let last, last.work == work { return last.story }
        let story = WorkStory(work, isRun: isRun, words: words(of:))
        last = (work, story)
        return story
    }

    func words(of step: StepState) -> StepWords {
        if let known = words[step.id] { return known }
        let read = StepWords(step)
        if step.status != .running { words[step.id] = read }
        return read
    }
}

// MARK: - Thoughts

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
            if line[i] == " ", previous == "." || previous == "?" || previous == "!" { starts.append(line.index(after: i)) }
            previous = line[i]
        }
        guard let start = starts.last(where: { line.distance(from: $0, to: line.endIndex) > 12 }) ?? starts.first else { return line }
        return String(line[start...])
    }
}

nonisolated extension Formats {
    /// How long a step took: "4s", "1m 12s", "2h 5m". Nil under a second:
    /// that it was quick is not news.
    static func elapsed(_ ms: Int64) -> String? {
        let seconds = (ms + 500) / 1_000
        if ms < 1_000 { return nil }
        if seconds < 60 { return "\(seconds)s" }
        if seconds < 3_600 { return seconds % 60 == 0 ? "\(seconds / 60)m" : "\(seconds / 60)m \(seconds % 60)s" }
        return "\(seconds / 3_600)h \((seconds % 3_600) / 60)m"
    }
}
