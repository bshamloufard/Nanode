import SwiftUI

// The agent's work, told at three distances.
//
// - Read past, a stretch of it is one sentence that says what was done and
//   what came of it ("Edited limiter.ts, ran the tests · 241 passed").
// - Opened, it is its beats, in order, beside a plain line.
// - A beat opens to the thing itself, under it: the diff, the output, the
//   thought.
//
// While the agent is at it the last few beats stay open above the live row
// and the ones before them are in the sentence, so the page tells the past
// briefly, the present in full, and never grows with the work.

extension WorkStory {
    /// How many beats stay open while the agent is at it.
    private static var unfolded: Int { 3 }

    /// The beats of live work that stand open, and the ones before them.
    var parted: (earlier: [WorkBeat], latest: [WorkBeat]) {
        (beats.dropLast(Self.unfolded), beats.suffix(Self.unfolded))
    }

    /// The one thing there is to open, when there is no more than that.
    var only: WorkBeat? { beats.leaves.count == 1 ? beats.leaves[0] : nil }
}

/// A stretch of work in a sentence. While the agent is at it, the sentence
/// tells what the steps below it do not.
struct WorkSentence: View {
    let work: WorkState
    let folding: Folding
    let openTask: (_ taskID: String) -> Void

    @State private var reader = WorkReader()
    @State private var earlierReader = WorkReader()
    @Environment(\.onlySort) private var only
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let story = reader.story(of: work)
        let isOpen = folding.isOpen(.stretch(work.id))
        let line = isOpen || !work.isLive ? story : earlier(in: story)
        VStack(spacing: 0) {
            if let line {
                StoryLine(story: line, isOpen: isOpen, action: action(story))
                    .transition(.words)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        // With nothing to say yet it is no stop for VoiceOver.
        .accessibilityElement(children: .contain)
        // Its steps tell which of them it is about.
        .off(only != nil && story.only == nil)
    }

    /// Nil where there is nothing more to see.
    private func action(_ story: WorkStory) -> (() -> Void)? {
        if !work.isLive, let only = story.only {
            if let task = only.taskID { return { openTask(task) } }
            // The sentence says how long it thought, and not what.
            if !only.hasThing, only.kind != .thought || only.text.isEmpty { return nil }
        }
        return { folding.toggle(.stretch(work.id), at: "work:" + work.id, still: reduceMotion) }
    }

    private func earlier(in story: WorkStory) -> WorkStory? {
        let beats = story.parted.earlier
        guard !beats.isEmpty else { return nil }
        return earlierReader.story(of: WorkState(id: work.id, parts: beats.flatMap(\.parts)))
    }
}

/// The steps of a stretch of work, under its sentence.
struct WorkSteps: View {
    let work: WorkState
    let folding: Folding
    let open: (WorkBeat) -> Void

    @State private var reader = WorkReader()

    var body: some View {
        let story = reader.story(of: work)
        VStack(alignment: .leading, spacing: 0) {
            if work.isLive {
                let (earlier, latest) = story.parted
                Unfold(share: folding.share(.stretch(work.id)), ready: folding.isReady) {
                    WorkRail(beats: earlier, folding: folding, goesOn: true, open: open)
                }
                // The beats move along the line like a belt: the newest
                // comes out of the live row, the oldest goes in under the
                // sentence.
                Blind {
                    WorkRail(beats: latest, folding: folding, isBrief: true, goesOn: true, open: open)
                }
            } else if let only = story.only {
                StepThing(beat: only, open: open).equatable()
                    .padding(.leading, WorkRail.inset)
            } else {
                WorkRail(beats: story.beats, folding: folding, open: open)
            }
        }
    }
}

/// All the work of a run in a sentence, while the run is folded.
struct RunSentence: View {
    let work: WorkState
    let toggle: () -> Void
    @State private var reader = WorkReader(isRun: true)

    var body: some View {
        StoryLine(story: reader.story(of: work), isOpen: false, hint: "Shows how it got there", action: toggle)
    }
}

// MARK: - The sentence

/// A stretch of work in a sentence, ending in what came of it and, where it
/// opens, a chevron that turns as it does.
struct StoryLine: View {
    let story: WorkStory
    let isOpen: Bool
    var hint: String?
    let action: (() -> Void)?

    var body: some View {
        Button { action?() } label: {
            ZStack(alignment: .topLeading) {
                words
                    .type(.rowTitle, weight: .regular, leading: .prose)
                    .textRenderer(TurningChevron(isOpen: isOpen))
                    .animation(Motion.disclose, value: isOpen)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
                    // It is told again each time a beat joins it.
                    .id(spoken)
                    .transition(.words)
            }
            .padding(.vertical, TimelineLayout.hold)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .buttonStyle(.press(.row, dimsWhenDisabled: false))
        .disabled(action == nil)
        .accessibilityLabel(spoken)
        .accessibilityHint(action == nil ? "" : hint ?? (isOpen ? "Hides the steps" : "Shows the steps"))
    }

    /// One text, so the ending follows the last word wherever the sentence
    /// wraps. The outcome stays on one line, and the counts and the chevron
    /// with it, or with the last word.
    private var words: Text {
        var text = Text(story.sentence).foregroundStyle(Palette.textSecondary)
        if let outcome = story.outcome {
            let words = Text(outcome.unbroken)
                .foregroundStyle(story.isTrouble ? Tone.failed.color : Palette.textSecondary)
            text = Text("\(text)\(Text("\u{A0}· ").foregroundStyle(Palette.textFaint))\(words)")
        }
        if story.added > 0 {
            text = Text("\(text)\u{A0}\(Text("+\(story.added)").foregroundStyle(Tone.done.color).monospacedDigit())")
        }
        if story.removed > 0 {
            text = Text("\(text)\u{A0}\(Text("−\(story.removed)").foregroundStyle(Tone.failed.color).monospacedDigit())")
        }
        return action == nil ? text : text.withChevron
    }

    private var spoken: String {
        var parts = [story.sentence]
        if let outcome = story.outcome { parts.append(outcome) }
        if story.added > 0 { parts.append("\(story.added) lines added") }
        if story.removed > 0 { parts.append("\(story.removed) removed") }
        return parts.joined(separator: ", ")
    }
}

// MARK: - The steps

/// Beats beside a plain line, in the order they happened: what each was,
/// and at the end of its row what came of it.
struct WorkRail: View {
    /// How far in from the sentence what it opened to stands.
    static let inset: CGFloat = 20
    /// The line's width, and how far in it is to stand under the sentence.
    private static let line: (width: CGFloat, x: CGFloat) = (2, 1)
    /// How soft a beat is that is not of the sort the reader asked for.
    fileprivate static let hush: CGFloat = 3.1

    let beats: [WorkBeat]
    let folding: Folding
    /// One line a beat: the last few of a run that is still going.
    var isBrief = false
    /// More follows below: the line does not end here.
    var goesOn = false
    let open: (WorkBeat) -> Void
    @Environment(\.onlySort) private var only
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(beats) { beat in
                BeatRows(beat: beat, folding: folding, isBrief: isBrief, open: open)
                    .transition(isBrief && !reduceMotion ? .belt : .opacity)
            }
        }
        .padding(.leading, Self.inset)
        // The line beside them belongs to none of them.
        .accessibilityElement(children: .contain)
        .background(alignment: .topLeading) {
            if !beats.isEmpty {
                Capsule()
                    .fill(Palette.fillStrong)
                    .frame(width: Self.line.width)
                    .padding(.top, TimelineLayout.hold)
                    .padding(.bottom, goesOn ? 0 : TimelineLayout.hold)
                    .padding(.leading, Self.line.x)
                    .off(only != nil, blur: 0)
            }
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

/// A beat, and under it what it opens to: the beats folded into it, or the
/// thing itself.
private struct BeatRows: View {
    let beat: WorkBeat
    let folding: Folding
    let isBrief: Bool
    let open: (WorkBeat) -> Void
    @Environment(\.onlySort) private var only
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let thing = Folding.Thing.part(beat.id)
        VStack(alignment: .leading, spacing: 0) {
            BeatRow(beat: beat, isOpen: folding.isOpen(thing), isBrief: isBrief, action: action(thing))
            Unfold(share: folding.share(thing)) {
                if beat.members.isEmpty {
                    StepThing(beat: beat, open: open).equatable()
                        .padding(.bottom, TimelineLayout.hold)
                } else {
                    VStack(alignment: .leading, spacing: 0) {
                        // Typed, as a view cannot hold more of itself.
                        ForEach(beat.members) { AnyView(BeatRows(beat: $0, folding: folding, isBrief: isBrief, open: open)) }
                    }
                    .padding(.leading, Spacing.m)
                }
            }
        }
        .off(only != nil && WorkSort(beat.kind) != only, blur: WorkRail.hush)
    }

    /// Nil where there is nothing more to see. One that started a task
    /// leads to what the task prints.
    private func action(_ thing: Folding.Thing) -> (() -> Void)? {
        if beat.taskID != nil { return { open(beat) } }
        guard !beat.members.isEmpty || beat.hasThing else { return nil }
        return { folding.toggle(thing, at: beat.id, still: reduceMotion) }
    }
}

private struct BeatRow: View {
    let beat: WorkBeat
    let isOpen: Bool
    let isBrief: Bool
    let action: (() -> Void)?

    var body: some View {
        Button { action?() } label: {
            HStack(alignment: .firstTextBaseline, spacing: Spacing.m) {
                words
                Spacer(minLength: 0)
                ending
            }
            .padding(.vertical, TimelineLayout.hold)
        }
        .buttonStyle(.press(.row, dimsWhenDisabled: false))
        .disabled(action == nil)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spoken)
        .accessibilityHint(action == nil ? "" : isOpen ? "Hides what it took" : "Shows what it took")
        .accessibilityAddTraits(.isButton)
    }

    @ViewBuilder
    private var words: some View {
        if beat.kind == .thought {
            Text(beat.text.isEmpty ? "Thought" : beat.text)
                .type(.subtitle)
                .foregroundStyle(Palette.textTertiary)
                .lineLimit(isBrief ? 1 : 3)
                .multilineTextAlignment(.leading)
        } else {
            // Looking around is one beat that grows. "3 files" ticks over
            // to "4 files"; other words take the place of these.
            ZStack(alignment: Alignment(horizontal: .leading, vertical: .firstTextBaseline)) {
                Text(beat.text)
                    .type(.callout, weight: .regular)
                    .foregroundStyle(beat.isTrouble && beat.outcome == nil ? Tone.failed.color : Palette.textSecondary)
                    .lineLimit(isBrief ? 1 : 2)
                    .multilineTextAlignment(.leading)
                    .contentTransition(.numericText())
                    .id(beat.text.filter { !$0.isNumber })
                    .transition(.words)
            }
        }
    }

    private var ending: some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.m) {
            BeatResult(beat: beat)
            Image(systemName: "chevron.right")
                .icon(.micro)
                .foregroundStyle(Palette.textFaint)
                .rotationEffect(.degrees(isOpen ? 90 : 0))
                .animation(Motion.disclose, value: isOpen)
                // The results stand in one column, with or without it.
                .opacity(action == nil ? 0 : 1)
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
                Text(outcome).foregroundStyle(beat.isTrouble ? Tone.failed.color : Palette.textTertiary)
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
        HStack(spacing: Spacing.snug) {
            if added > 0 { Text("+\(added)").foregroundStyle(Tone.done.color) }
            if removed > 0 { Text("−\(removed)").foregroundStyle(Tone.failed.color) }
        }
        .monospacedDigit()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(added) added, \(removed) removed")
    }
}

private extension String {
    /// The same words, kept on one line.
    var unbroken: String { replacingOccurrences(of: " ", with: "\u{A0}") }
}
