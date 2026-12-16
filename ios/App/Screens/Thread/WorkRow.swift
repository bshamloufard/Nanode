import SwiftUI

// The agent's work, told at three distances.
//
// - Read past, a stretch of it is one sentence that says what was done and
//   what came of it ("Edited limiter.ts, ran the tests · 241 passed").
// - Opened, it is its beats, in order, down a thin line.
// - A beat opens to the thing itself: the diff, the output, the thought.
//
// While the agent is at it the last few beats stay unfolded above the live
// row and the ones before them fold into the sentence, so the page tells
// the past briefly, the present in full, and never grows with the work.

/// A stretch of work in the timeline.
struct WorkRow: View {
    let work: WorkState
    /// The runs and beats the reader has opened.
    let opened: Set<String>
    let toggle: (_ id: String) -> Void
    let open: (WorkBeat) -> Void

    @State private var reader = WorkReader()
    @State private var earlierReader = WorkReader()

    /// How many beats a live run leaves unfolded.
    static let unfolded = 3

    var body: some View {
        let story = reader.story(of: work)
        let isOpen = opened.contains(work.id)
        let shown = isOpen ? story.beats : work.isLive ? story.beats.suffix(Self.unfolded) : []
        let line = isOpen || !work.isLive ? story : earlier(than: shown, in: story)

        VStack(alignment: .leading, spacing: 0) {
            if let line {
                StoryLine(story: line, isOpen: isOpen) {
                    // With one thing to open there is nothing to unfold.
                    if !work.isLive, !isOpen, let only = story.beats.leaves.first, story.beats.leaves.count == 1 {
                        open(only)
                    } else {
                        toggle(work.id)
                    }
                }
                .transition(.words)
            }
            // The rail opens and closes like a blind. While the agent is at
            // it the beats move along it like a belt: the newest comes out
            // of the live row, the oldest goes in under the sentence.
            Blind {
                WorkRail(beats: shown, opened: opened, isBrief: !isOpen, continues: work.isLive, toggle: toggle, open: open)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// What the live run did before the beats on show.
    private func earlier(than shown: [WorkBeat], in story: WorkStory) -> WorkStory? {
        let beats = story.beats.dropLast(shown.count)
        guard !beats.isEmpty else { return nil }
        return earlierReader.story(of: WorkState(id: work.id, parts: beats.flatMap(\.parts)))
    }
}

// MARK: - The sentence

/// A stretch of work in a sentence, ending in what came of it and a
/// chevron that turns as it opens.
struct StoryLine: View {
    let story: WorkStory
    let isOpen: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            ZStack(alignment: .topLeading) {
                words
                    .type(.rowTitle, weight: .regular)
                    .lineSpacing(3)
                    .textRenderer(TurningChevron(isOpen: isOpen))
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
                    // It is told again each time a beat joins it.
                    .id(spoken)
                    .transition(.words)
            }
            .padding(.vertical, TimelineLayout.hold)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .buttonStyle(.press(.row))
        .accessibilityLabel(spoken)
        .accessibilityHint(isOpen ? "Hides the steps" : "Shows the steps")
    }

    /// One text, so the ending follows the last word wherever the sentence
    /// wraps. The outcome stays on one line, and the counts and the chevron
    /// with it, or with the last word.
    private var words: Text {
        var text = Text(story.sentence).foregroundStyle(Palette.textSecondary)
        if let outcome = story.outcome {
            let mark = Text(story.isTrouble ? "\(Image(systemName: "xmark"))\u{A0}" : "")
                .font(.system(size: IconSize.micro.points, weight: .heavy))
                .foregroundStyle(Tone.failed.color)
            let words = Text(outcome.unbroken)
                .foregroundStyle(story.isTrouble ? Palette.text : Palette.textSecondary)
            text = Text("\(text)\(Text("\u{A0}· ").foregroundStyle(Palette.textFaint))\(mark)\(words)")
        }
        if story.added > 0 {
            text = Text("\(text)\u{A0}\(Text("+\(story.added)").foregroundStyle(Tone.done.color).monospacedDigit())")
        }
        if story.removed > 0 {
            text = Text("\(text)\u{A0}\(Text("−\(story.removed)").foregroundStyle(Tone.failed.color).monospacedDigit())")
        }
        return text.withChevron
    }

    private var spoken: String {
        var parts = [story.sentence]
        if let outcome = story.outcome { parts.append(outcome) }
        if story.added > 0 { parts.append("\(story.added) lines added") }
        if story.removed > 0 { parts.append("\(story.removed) removed") }
        return parts.joined(separator: ", ")
    }
}

// MARK: - The rail

/// Beats down a thin line, in the order they happened: each with a node on
/// the line, what it was, and at the end of its row what came of it.
struct WorkRail: View {
    let beats: [WorkBeat]
    let opened: Set<String>
    /// One line a beat: the last few of a run that is still going.
    var isBrief = false
    /// The line goes on to the row below: the agent is still at it.
    var continues = false
    let toggle: (_ id: String) -> Void
    let open: (WorkBeat) -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private struct Row: Identifiable {
        var beat: WorkBeat
        var isMember = false
        var id: String { beat.id }
    }

    private var rows: [Row] {
        beats.flatMap { beat in
            let members = opened.contains(beat.id) ? beat.members : []
            return [Row(beat: beat)] + members.map { Row(beat: $0, isMember: true) }
        }
    }

    var body: some View {
        let rows = rows
        ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
            BeatRow(
                beat: row.beat, isMember: row.isMember, isOpen: opened.contains(row.beat.id), isBrief: isBrief,
                starts: index == 0, ends: index == rows.count - 1 && !continues
            ) {
                if row.beat.members.isEmpty { open(row.beat) } else { toggle(row.beat.id) }
            }
            .transition(isBrief && !reduceMotion ? .belt : .opacity)
        }
    }
}

private extension AnyTransition {
    /// In from the live row below, out under the sentence above. What
    /// leaves is gone at once: a run that ends takes all its beats with it,
    /// and the agent's next words come up through where they stood.
    static var belt: AnyTransition {
        .asymmetric(
            insertion: .push(from: .bottom),
            removal: .move(edge: .top).combined(with: .opacity.animation(Motion.swapOut)))
    }
}

private struct BeatRow: View {
    let beat: WorkBeat
    /// It is inside the beat above it.
    let isMember: Bool
    let isOpen: Bool
    let isBrief: Bool
    let starts: Bool
    let ends: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(alignment: .firstTextBaseline, spacing: Spacing.m) {
                node
                words
                Spacer(minLength: 0)
                ending
            }
            .padding(.vertical, TimelineLayout.hold)
            .background(alignment: .topLeading) { RailLine(starts: starts, ends: ends) }
        }
        .buttonStyle(.press(.row))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spoken)
        .accessibilityHint(beat.members.isEmpty ? "Opens it" : isOpen ? "Hides what it took" : "Shows what it took")
        .accessibilityAddTraits(.isButton)
    }

    /// What sort of thing it was; a cross where it ended badly. A thought,
    /// and a beat inside another, is only a point on the line.
    @ViewBuilder
    private var node: some View {
        if beat.isTrouble {
            glyph("xmark", weight: .heavy, color: Tone.failed.color)
        } else if case .step(let kind) = beat.kind, !isMember {
            glyph(kind.symbol, weight: .medium, color: Palette.textTertiary)
        } else {
            RailNode(width: 10) { Circle().fill(Palette.textFaint).frame(width: 4, height: 4) }
                .besideWords()
        }
    }

    private func glyph(_ name: String, weight: Font.Weight, color: Color) -> some View {
        RailNode(width: 24) {
            Image(systemName: name)
                .icon(name == "xmark" ? .micro : .small, weight: weight)
                .foregroundStyle(color)
        }
    }

    @ViewBuilder
    private var words: some View {
        if beat.kind == .thought {
            Text(beat.text.isEmpty ? "Thought" : beat.text)
                .type(.subtitle)
                .lineSpacing(3)
                .foregroundStyle(Palette.textTertiary)
                .lineLimit(isBrief ? 1 : 3)
                .multilineTextAlignment(.leading)
        } else {
            // Looking around is one beat that grows. "3 files" ticks over
            // to "4 files"; other words take the place of these.
            ZStack(alignment: Alignment(horizontal: .leading, vertical: .firstTextBaseline)) {
                Text(beat.text)
                    .type(.callout, weight: .regular)
                    .foregroundStyle(isMember ? Palette.textTertiary : Palette.textSecondary)
                    .lineLimit(isBrief ? 1 : 2)
                    .multilineTextAlignment(.leading)
                    .contentTransition(.numericText())
                    .id(beat.text.filter { !$0.isNumber })
                    .transition(.words)
            }
        }
    }

    private var ending: some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
            BeatResult(beat: beat)
            Image(systemName: "chevron.right")
                .icon(.micro)
                .foregroundStyle(Palette.textFaint)
                .rotationEffect(.degrees(isOpen ? 90 : 0))
        }
        // The words give way before the result does.
        .fixedSize()
        .layoutPriority(1)
    }

    private var spoken: String {
        var parts = [beat.kind == .thought ? "Thought: \(beat.text)" : beat.text]
        if let outcome = beat.outcome { parts.append(outcome) }
        if beat.added > 0 { parts.append("\(beat.added) lines added") }
        if beat.removed > 0 { parts.append("\(beat.removed) removed") }
        if let time = beat.time { parts.append("took \(time)") }
        return parts.joined(separator: ", ")
    }
}

/// What came of a beat: the lines it changed, what its output says, or how
/// long it took when there is nothing else to say.
private struct BeatResult: View {
    let beat: WorkBeat

    var body: some View {
        Group {
            if beat.added > 0 || beat.removed > 0 {
                LineCounts(added: beat.added, removed: beat.removed)
            } else if let outcome = beat.outcome {
                Text(outcome).foregroundStyle(beat.isTrouble ? Palette.text : Palette.textTertiary)
            } else if let time = beat.time {
                Text(time).foregroundStyle(Palette.textTertiary)
            }
        }
        .transition(.words)
        .type(.caption)
        .monospacedDigit()
        .lineLimit(1)
    }
}

/// "+38 −4": lines put in and taken out. A count is a sign, so it takes
/// the hue; a count of nothing is not said.
struct LineCounts: View {
    let added: Int
    let removed: Int

    var body: some View {
        HStack(spacing: Spacing.xs + Spacing.xxs) {
            if added > 0 { Text("+\(added)").foregroundStyle(Tone.done.color) }
            if removed > 0 { Text("−\(removed)").foregroundStyle(Tone.failed.color) }
        }
        .monospacedDigit()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(added) added, \(removed) removed")
    }
}

// MARK: - The line and its nodes

/// A point on the line: what stands there, with the line parted around it.
struct RailNode<Content: View>: View {
    /// How much of the line it clears.
    let width: CGFloat
    @ViewBuilder var content: Content

    var body: some View {
        content
            .frame(width: RailLine.column)
            .background { Circle().fill(Palette.background).frame(width: width, height: width) }
            .accessibilityHidden(true)
    }
}

/// The line down a stretch of work, behind its nodes: from the first one
/// to the last, or on into the live row while there is one.
struct RailLine: View {
    /// The nodes' column, as wide as the live row's mark.
    static let column: CGFloat = StepMark.size
    /// Where a row's node stands, from the row's top.
    static let nodeY: CGFloat = TimelineLayout.hold + 9

    /// It begins at this row's node.
    var starts = false
    /// It stops at this row's node.
    var ends = false
    @Environment(\.pixelLength) private var pixel

    var body: some View {
        Rectangle()
            .fill(Palette.fillStrong)
            // Two pixels, so it sits on whole ones in the column's middle.
            .frame(width: pixel * 2)
            .padding(.top, starts ? Self.nodeY : 0)
            .frame(maxHeight: ends ? Self.nodeY : .infinity, alignment: .top)
            .frame(width: Self.column)
            .accessibilityHidden(true)
    }
}

extension View {
    /// Stands a mark with its middle on the middle of the letters beside
    /// it, in a stack aligned on their first baseline.
    func besideWords() -> some View {
        alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + 5 }
    }
}

extension StepKind {
    var symbol: String {
        switch self {
        case .read: "doc.text"
        case .search: "magnifyingglass"
        case .web: "globe"
        case .edit: "pencil"
        case .create: "plus"
        case .command: "terminal"
        case .check: "checkmark"
        case .ship: "arrow.triangle.branch"
        case .screen: "cursorarrow"
        case .task: "square.stack.3d.up"
        case .note: "list.bullet"
        }
    }
}

private extension String {
    /// The same words, kept on one line.
    var unbroken: String { replacingOccurrences(of: " ", with: "\u{A0}") }
}
