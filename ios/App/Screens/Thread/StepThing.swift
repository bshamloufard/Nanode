import SwiftUI

/// The thing itself, under the step it is from: the lines an edit changed,
/// a command and the end of what it printed, a thought in full. It is a
/// first look; a tap opens the step's page, with all of it.
struct StepThing: View, Equatable {
    let beat: WorkBeat
    let open: (WorkBeat) -> Void

    nonisolated static func == (a: StepThing, b: StepThing) -> Bool { a.beat == b.beat }

    var body: some View {
        Button {
            open(beat)
        } label: {
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(StepGlance.lines(of: beat).enumerated()), id: \.offset) { _, line in
                    StepGlanceLine(line: line)
                }
            }
            .padding(.vertical, Spacing.s)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Palette.fillQuiet)
            .clipShape(.rounded(Radius.row))
        }
        .buttonStyle(.press(.row))
        .accessibilityHint("Opens all of it")
    }
}

private struct StepGlanceLine: View {
    let line: StepGlance.Line
    /// Lines of code nearly touch: they are one piece.
    private static let gap: CGFloat = 3

    var body: some View {
        Text(line.text.isEmpty ? " " : line.text)
            .type(line.isCode ? .monoSmall : .subtitle)
            .foregroundStyle(line.isQuiet ? Palette.textTertiary : Palette.textStrong)
            .lineLimit(line.isCode ? 1 : 12)
            .multilineTextAlignment(.leading)
            .padding(.horizontal, Spacing.ml)
            .padding(.vertical, Self.gap)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(line.tone.background ?? .clear)
    }
}

/// What there is to see of a beat at a glance.
private enum StepGlance {
    struct Line {
        var text: String
        var tone: CodeTone = .plain
        var isCode = true
        var isQuiet = false
    }

    /// More than this is read on the step's own page.
    private static let most = 12

    static func lines(of beat: WorkBeat) -> [Line] {
        guard let first = StepEvidence.all(of: beat.parts).first else { return [] }
        switch first {
        case .prose(let text):
            return [Line(text: String(ThoughtWords.plain(text).prefix(2_000)), isCode: false)]
        case .diff(_, let changes):
            return start(
                of: LineDiff.lines(changes).map {
                    Line(
                        text: DisplayText.line(String($0.text.dropFirst($0.kind == .hunk ? 0 : 1))),
                        tone: CodeTone($0.kind))
                })
        case .file(_, let text, _):
            return start(
                of: text.split(separator: "\n", omittingEmptySubsequences: false).map {
                    Line(text: DisplayText.line($0))
                })
        case .run(let command, _, let output):
            return [Line(text: "$ " + DisplayText.line(command), isQuiet: true)] + end(of: output)
        case .answer(let facts, let output):
            return facts.map { Line(text: "\($0.label): \(DisplayText.line($0.value))", isCode: false, isQuiet: true) }
                + end(of: output)
        }
    }

    private static func start(of lines: [Line]) -> [Line] {
        guard lines.count > most else { return lines }
        return lines.prefix(most - 1) + [more(lines.count - most + 1)]
    }

    /// How it came out is at the end of what it printed.
    private static func end(of output: String?) -> [Line] {
        let lines = TaskLog.lines(of: (output ?? "").trimmingCharacters(in: .newlines)).map { line in
            Line(text: line.runs.map(\.text).joined())
        }
        guard lines.count > most else { return output?.isEmpty == false ? lines : [] }
        return [more(lines.count - most + 1)] + lines.suffix(most - 1)
    }

    private static func more(_ count: Int) -> Line {
        Line(text: "\(count) more lines", isCode: false, isQuiet: true)
    }
}

extension WorkBeat {
    /// There is more to see of it than its row says.
    var hasThing: Bool {
        parts.contains { part in
            switch part {
            // What does not fit its three lines.
            case .thought(let thought): return thought.text.count > 140
            case .step(let step):
                switch step.action {
                case .shell, .startTask, .write: return true
                case .edit(_, let changes) where !changes.isEmpty: return true
                default: return step.output?.isEmpty == false
                }
            }
        }
    }

    /// The task it started, when that is all it did.
    var taskID: String? {
        guard parts.count == 1, case .step(let step) = parts[0] else { return nil }
        return step.taskID
    }
}
