import SwiftUI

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
