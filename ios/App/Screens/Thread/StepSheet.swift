import SwiftUI

/// A step, opened from the thread: half the screen, so the story it is
/// from stays in sight, and all of it with a pull.
struct StepSheet: View {
    /// The stretch of work it is in, as the thread has it now.
    let work: WorkState
    /// The thought or call on show; turning the page changes it.
    @Binding var partID: String
    let openTerminal: (String) -> Void
    let openTask: (String) -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            StepPage(work: work, partID: $partID, openTerminal: openTerminal, openTask: openTask)
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button(role: .close) { dismiss() }
                    }
                }
        }
        .confirmsLinks()
        .appTextSizes()
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        .presentationBackground(Palette.background)
    }
}

/// One beat of the agent's work up close: the diff it made, the command and
/// what it printed, the thought in full. The ones before and after are a
/// tap away, so a whole stretch can be read through without going back to
/// the thread for each.
struct StepPage: View {
    let work: WorkState
    @Binding var partID: String
    let openTerminal: (String) -> Void
    let openTask: (String) -> Void

    @State private var reader = WorkReader()
    /// Which way the page last turned.
    @State private var forward = true
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let beats = reader.story(of: work).beats.leaves
        let place = beats.firstIndex { $0.parts.contains { $0.id == partID } } ?? 0
        // Nothing beside the page: a page on its way out is drawn under
        // whatever else the stack holds.
        ZStack {
            if beats.indices.contains(place) {
                BeatPage(beat: beats[place], openTerminal: openTerminal, openTask: openTask)
                    .id(beats[place].id)
                    .transition(turn)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Palette.background)
        .safeAreaBar(edge: .bottom, spacing: 0) {
            if beats.count > 1 {
                pager(beats, at: place)
            }
        }
        .navigationBarTitleDisplayMode(.inline)
    }

    private var turn: AnyTransition {
        reduceMotion ? .words : .push(from: forward ? .trailing : .leading)
    }

    private func pager(_ beats: [WorkBeat], at place: Int) -> some View {
        HStack(spacing: 0) {
            IconButton("chevron.left", label: "Previous step", surface: .plain) { go(to: place - 1, in: beats) }
                .disabled(place == 0)
            Text("\(place + 1) of \(beats.count)")
                .type(.label)
                .monospacedDigit()
                .foregroundStyle(Palette.textStrong)
                .contentTransition(.numericText(value: Double(place)))
                .frame(minWidth: 64)
            IconButton("chevron.right", label: "Next step", surface: .plain) { go(to: place + 1, in: beats) }
                .disabled(place == beats.count - 1)
        }
        .navGlass(in: .capsule, interactive: true)
        .padding(.bottom, Spacing.s)
        .sensoryFeedback(.selection, trigger: place)
    }

    private func go(to place: Int, in beats: [WorkBeat]) {
        guard beats.indices.contains(place), let part = beats[place].parts.first else { return }
        forward = place > (beats.firstIndex { $0.parts.contains { $0.id == partID } } ?? 0)
        withAnimation(Motion.navigation(reduced: reduceMotion, duration: 0.35)) { partID = part.id }
    }
}

/// A beat's page: its words in the bar, what came of it under them, and
/// the thing itself.
private struct BeatPage: View {
    let beat: WorkBeat
    let openTerminal: (String) -> Void
    let openTask: (String) -> Void

    @AppStorage(CodeReader.wrapsKey) private var wraps = true
    @State private var copies = 0

    var body: some View {
        let evidence = StepEvidence.all(of: beat.parts)
        Group {
            if evidence.count == 1, let only = evidence.first, only.isCode {
                CodePage(evidence: only, wraps: wraps)
            } else {
                ReadingPage(evidence: evidence, isLive: isOpen, startsAtEnd: startsAtEnd)
            }
        }
        .navigationTitle(title)
        .navigationSubtitle(subtitle)
        .toolbar {
            ToolbarItem(placement: .topBarLeading) { options(evidence) }
        }
        .sensoryFeedback(.success, trigger: copies)
    }

    /// A file by its name; anything else by what was done.
    private var title: String {
        guard let words else { return "Thought" }
        return words.path.map(StepWords.name) ?? (isOpen ? words.now : beat.text)
    }

    /// "Edited · src/cart · +38 −4", "2 failed · 14s".
    private var subtitle: String {
        var said: [String] = []
        if let words, let path = words.path {
            said.append((isOpen ? words.verb.doing : words.did).sentenceStart)
            let folder = StepWords.folder(of: path)
            if !folder.isEmpty { said.append(folder) }
        }
        if let outcome = beat.outcome { said.append(outcome) }
        if let lines = Formats.lines(added: beat.added, removed: beat.removed) { said.append(lines) }
        if let time = beat.time { said.append(time) }
        return said.joined(separator: " · ")
    }

    /// The step in words; nil for a thought.
    private var words: StepWords? { beat.steps.first.map { StepWords($0) } }

    private var isOpen: Bool { beat.parts.contains(where: \.isOpen) }

    /// What a check found is at the end of what it printed, and so is what
    /// is being printed now.
    private var startsAtEnd: Bool { beat.kind == .step(.check) || isOpen }

    @ViewBuilder
    private func options(_ evidence: [StepEvidence]) -> some View {
        let terminal = beat.steps.compactMap(\.terminalID).first
        let task = beat.steps.compactMap(\.taskID).first
        Menu {
            if evidence.contains(where: \.isCode) {
                Toggle(isOn: $wraps) { Label("Wrap lines", systemImage: "arrow.turn.down.left") }
            }
            ForEach(Array(evidence.flatMap(\.copyable).enumerated()), id: \.offset) { _, piece in
                Button {
                    UIPasteboard.general.string = piece.text
                    copies += 1
                } label: { Label("Copy \(piece.name)", systemImage: "doc.on.doc") }
            }
            if let task {
                Button { openTask(task) } label: { Label("Open its output", systemImage: "text.alignleft") }
            }
            if let terminal {
                Button { openTerminal(terminal) } label: { Label("Open in terminal", systemImage: "terminal") }
            }
        } label: {
            Image(systemName: "ellipsis").accessibilityLabel("Options")
        }
    }
}

// MARK: - Code

/// A diff or a file, full page, in the reader every file and diff uses.
private struct CodePage: View {
    let evidence: StepEvidence
    let wraps: Bool
    @State private var documents = StepDocuments()

    var body: some View {
        CodeReader(document: documents.document(of: evidence), wraps: wraps)
            .ignoresSafeArea(edges: .bottom)
    }
}

/// A step's document, made once for as long as the step reads the same. A
/// call carries 32 KiB at most, 3 ms' work, so it is made as the page is
/// drawn: the page comes in with its text, not ahead of it.
private final class StepDocuments {
    private var last: (evidence: StepEvidence, document: CodeDocument)?

    func document(of evidence: StepEvidence) -> CodeDocument {
        if let last, last.evidence == evidence { return last.document }
        let document = evidence.document
        last = (evidence, document)
        return document
    }
}

private extension StepEvidence {
    var isCode: Bool {
        switch self {
        case .diff, .file: true
        case .prose, .run, .answer: false
        }
    }

    var document: CodeDocument {
        switch self {
        case .diff(_, let changes): CodeDocument(LineDiff.lines(changes).map { ($0.text, CodeTone($0.kind)) })
        case .file(let path, let text, let firstLine):
            CodeDocument(file: text, language: CodeLanguage.of(fileName: path), firstLine: firstLine)
        case .prose, .run, .answer: CodeDocument([])
        }
    }

    /// What its menu offers to copy.
    var copyable: [(name: String, text: String)] {
        let all: [(String, String?)] = switch self {
        case .prose(let text): [("thought", text)]
        case .diff(_, let changes): [("new text", changes.map(\.new).joined(separator: "\n"))]
        case .file(_, let text, _): [("text", text)]
        case .run(let command, _, let output): [("command", command), ("output", output)]
        case .answer(_, let output): [("answer", output)]
        }
        return all.compactMap { name, text in text.flatMap { $0.isEmpty ? nil : (name, $0) } }
    }
}

private extension WorkBeat {
    var steps: [StepState] {
        parts.compactMap { if case .step(let step) = $0 { step } else { nil } }
    }
}

// MARK: - Words and output

/// A thought, a command with its output, an answer: read down the page,
/// and followed while it is still being written.
private struct ReadingPage: View {
    let evidence: [StepEvidence]
    let isLive: Bool
    let startsAtEnd: Bool

    @State private var following = true

    var body: some View {
        if startsAtEnd {
            FollowingScroll(following: $following, stride: .line, rows: Array(evidence.indices), id: \.self) { _, _ in
                page(ScrollEnd(height: Spacing.l))
            }
                .defaultScrollAnchor(.top, for: .alignment)
                .overlay(alignment: .bottomTrailing) {
                    if !following, isLive {
                        FloatingPill("Latest", systemImage: "arrow.down") { following = true }
                            .padding(.trailing, Layout.pageMargin)
                            .transition(.opacity.combined(with: .offset(y: Spacing.s)))
                    }
                }
                .animation(Motion.pop(), value: following)
        } else {
            ScrollView { page(Color.clear.frame(height: Spacing.l)) }
        }
    }

    private func page(_ end: some View) -> some View {
        LazyVStack(alignment: .leading, spacing: 0) {
            ForEach(Array(evidence.enumerated()), id: \.offset) { index, piece in
                // Not a padding: a piece is as many rows as it printed
                // lines, and each of them would take it.
                Color.clear.frame(height: index == 0 ? Spacing.s : Spacing.xxl)
                EvidenceView(evidence: piece, isLive: isLive) { following = false }
            }
            end
        }
    }
}

private struct EvidenceView: View {
    let evidence: StepEvidence
    let isLive: Bool
    /// The reader opened a long command.
    let opens: () -> Void

    var body: some View {
        switch evidence {
        case .prose(let text):
            MarkdownText(source: text)
                .padding(.horizontal, Layout.edge)
        case .run(let command, let note, let output):
            VStack(alignment: .leading, spacing: Spacing.m) {
                if let note {
                    Text(DisplayText.text(note))
                        .type(.callout, weight: .regular)
                        .foregroundStyle(Palette.textSecondary)
                        .padding(.horizontal, Spacing.xs)
                }
                CommandBlock(command: command, lines: 6, opens: opens)
            }
            .padding(.horizontal, Layout.pageMargin)
            .padding(.bottom, Spacing.m)
            OutputLines(output: output, none: isLive ? "Nothing printed yet" : "It printed nothing")
        case .answer(let facts, let output):
            if !facts.isEmpty {
                FactRows(facts: facts.map { ($0.label, DisplayText.text($0.value), $0.mono) })
                    .padding(.horizontal, Layout.edge)
                    .padding(.bottom, Spacing.m)
            }
            // What was asked can be all there is to it: a tap on a button.
            if output != nil || isLive || facts.isEmpty {
                OutputLines(output: output, none: isLive ? "No answer yet" : "Nothing more to show")
            }
        case .diff, .file:
            EvidenceExcerpt(evidence: evidence)
                .padding(.horizontal, Layout.pageMargin)
        }
    }
}

/// What something printed, as a terminal would draw it. A call's output is
/// 32 KiB at most, so it is read as it is drawn and a page opens whole.
private struct OutputLines: View {
    let output: String?
    /// Said in its place while there is none.
    let none: String

    var body: some View {
        if let output, !output.isEmpty {
            ForEach(TaskLog.lines(of: output)) { line in
                LogLineView(line: line).equatable()
                    .padding(.horizontal, Layout.edge)
            }
            .textSelection(.enabled)
        } else {
            Text(none)
                .type(.subtitle)
                .foregroundStyle(Palette.textTertiary)
                .padding(.horizontal, Layout.edge)
        }
    }
}

/// An edit or a file among other things on a page: its first lines.
private struct EvidenceExcerpt: View {
    let evidence: StepEvidence

    var body: some View {
        Text(text)
            .type(.monoSmall)
            .lineSpacing(3)
            .foregroundStyle(Palette.textStrong)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(Spacing.m)
            .background(Palette.card, in: .rounded(Radius.inset))
    }

    private var text: String {
        switch evidence {
        case .diff(_, let changes): shown(LineDiff.lines(changes).prefix(40).map { $0.text[...] })
        case .file(_, let text, _):
            text.isEmpty ? "Empty file" : shown(text.split(separator: "\n", omittingEmptySubsequences: false).prefix(40))
        case .prose, .run, .answer: ""
        }
    }

    private func shown(_ lines: some Sequence<Substring>) -> String {
        lines.map { DisplayText.line($0) }.joined(separator: "\n")
    }
}
