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

private extension String {
    /// The same words, kept on one line.
    var unbroken: String { replacingOccurrences(of: " ", with: "\u{A0}") }
}
