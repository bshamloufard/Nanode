import SwiftUI

// The marks of work in progress: a step's state, a turn's stage, a process
// that writes, the calls a helper has made. Each is small, each moves only
// while that work goes on, and each stands still under Reduce Motion, where
// the words beside it carry the meaning. (What a thread is doing is
// `StatusMark`.)

// MARK: - A step

/// The mark of a helper or a task: the working blocks while it runs, then
/// the sign of how it ended. The only colour in its row is a failure's.
struct StepMark: View {
    static let size: CGFloat = 18
    let status: StepStatus

    var body: some View {
        // One mark at a time: the blocks leave before the end's mark lands.
        ZStack {
            switch status {
            case .running:
                StatusMark(state: .work, size: Self.size)
                    .transition(.swap)
            case .ok: Sign("checkmark").transition(.swap)
            case .error: Sign("xmark", tone: .failed).transition(.swap)
            case .interrupted: Sign("minus").transition(.swap)
            }
        }
        .frame(width: Self.size, height: Self.size)
        .transition(.opacity)
        .accessibilityHidden(true)
    }

    /// A small bare glyph in a step's mark's place, with nothing behind it.
    struct Sign: View {
        let name: String
        var tone = Tone.idle

        init(_ name: String, tone: Tone = .idle) {
            self.name = name
            self.tone = tone
        }

        var body: some View {
            Image(systemName: name)
                .icon(.small, weight: .semibold)
                .foregroundStyle(tone == .idle ? Palette.textTertiary : tone.color)
                .frame(width: StepMark.size, height: StepMark.size)
                .accessibilityHidden(true)
        }
    }
}

// MARK: - A process writing

/// How much a process wrote lately: five bars, the newest on the right,
/// each as tall as that sample was busy. All of them at rest means it is
/// quiet, which is a fact too. Grey: a process is not the agent's turn.
///
/// It moves only when a sample arrives, so what looks alive is alive.
struct ActivityTrace: View {
    static let bars = 5
    static let height: CGFloat = 12

    /// Oldest first, each 0...1. Fewer than five are padded on the left.
    let samples: [Double]
    /// The machine is paused: the bars are at rest and dimmer.
    var frozen = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var shown: [Double] {
        let tail = samples.suffix(Self.bars).map { min(1, max(0, $0)) }
        return Array(repeating: 0, count: Self.bars - tail.count) + tail
    }

    var body: some View {
        HStack(alignment: .bottom, spacing: 2) {
            ForEach(Array(shown.enumerated()), id: \.offset) { _, value in
                let level = frozen ? 0 : value
                Capsule()
                    .fill(level > 0 ? Palette.textStrong : Palette.textFaint)
                    .frame(width: 2, height: 2 + (Self.height - 2) * level)
            }
        }
        .frame(height: Self.height, alignment: .bottom)
        .animation(reduceMotion ? nil : Motion.disclose, value: shown)
        .accessibilityHidden(true)
    }
}

// MARK: - The calls a helper made

/// A tally of tool calls: one tick each, in order. Grey when done, the
/// agent's colour while it runs, the failed colour when it failed. Past
/// `limit` it shows the latest and counts the rest in words.
struct CallTrail: View {
    static let limit = 32

    let calls: [StepStatus]
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let hidden = max(0, calls.count - Self.limit)
        HStack(spacing: Spacing.s - Spacing.xxs) {
            if hidden > 0 {
                Text("+\(hidden)")
                    .type(.monoTiny)
                    .foregroundStyle(Palette.textTertiary)
            }
            HStack(spacing: 3) {
                // Keyed by place: a tick keeps its identity as it resolves.
                ForEach(Array(calls.enumerated()).suffix(Self.limit), id: \.offset) { _, status in
                    Tick(status: status)
                        .transition(reduceMotion ? .opacity : .scale(scale: 0.2, anchor: .bottom).combined(with: .opacity))
                }
            }
        }
        .frame(height: Tick.height)
        .animation(Motion.disclose, value: calls.count)
        .animation(Motion.tone, value: calls)
        .accessibilityHidden(true)
    }

    private struct Tick: View {
        static let height: CGFloat = 10
        let status: StepStatus

        var body: some View {
            Capsule()
                .fill(color)
                .frame(width: 3, height: status == .interrupted ? 4 : Self.height)
                .frame(height: Self.height, alignment: .bottom)
        }

        private var color: Color {
            switch status {
            case .running: Tone.agent.color
            case .ok: Palette.textFaint
            case .error: Tone.failed.color
            case .interrupted: Palette.textFaint
            }
        }
    }
}

// MARK: - A line that changes

/// One line of text that is replaced as news arrives (a process's last
/// line, a helper's latest call): the old line leaves upward as the new
/// one comes in from below. Under Reduce Motion it fades out, and the new
/// one in.
struct RollingLine<Content: View>: View {
    /// What the line says: a change of it is what rolls.
    let key: String
    @ViewBuilder var content: Content
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        // The box stays; the line inside it is what comes and goes, so
        // the one leaving is clipped by the box and never drawn over a
        // neighbour.
        ZStack(alignment: .leading) {
            content
                .id(key)
                .transition(reduceMotion ? .words : .push(from: .bottom))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .clipped()
        .animation(Motion.disclose, value: key)
    }
}

// MARK: - A value that changes too fast to read

/// Shows a value that can change faster than it can be read (what a busy
/// agent is doing, the last line of a build), each one long enough to be
/// taken in. Only the latest is ever shown next: what came and went in
/// between is left out, never queued.
struct Paced<Value: Equatable, Content: View>: View {
    let value: Value
    let pace: (_ shown: Value, _ next: Value) -> Pace
    @ViewBuilder let content: (Value) -> Content

    @State private var shown: (value: Value, since: ContinuousClock.Instant)?

    var body: some View {
        content(shown?.value ?? value)
            .task(id: value) {
                if let shown {
                    guard shown.value != value else { return }
                    let pace = pace(shown.value, value)
                    let wait = max(pace.stay - (ContinuousClock.now - shown.since), pace.settle)
                    if wait > .zero { try? await Task.sleep(for: wait) }
                    if Task.isCancelled { return }
                }
                shown = (value, .now)
            }
    }
}

/// When the next value may take the place of the one that is shown.
struct Pace {
    /// How long the shown one has been up, at least.
    var stay: Duration = .zero
    /// How long the next one has held, at least: what is over sooner than
    /// this is never shown.
    var settle: Duration = .zero

    static let atOnce = Pace()
}
