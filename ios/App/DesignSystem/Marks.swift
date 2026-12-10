import SwiftUI

// The marks of work in progress: a step's state, a turn that waits, a
// process that writes, the calls a helper has made. Each is small, each
// moves only when a fact arrives, and each stands still under Reduce
// Motion, where the words beside it carry the meaning.

// MARK: - A step

/// A step's mark, and the only colour in its row: the agent's colour
/// pulsing while it runs, a grey check when done, the failed colour when it
/// failed, a dim dash when interrupted. A tool call's row, a subagent's
/// row and a task's row all use it.
struct StepMark: View {
    static let size: CGFloat = 18
    let status: StepStatus

    var body: some View {
        ZStack {
            switch status {
            case .running:
                Circle().strokeBorder(Tone.agent.color, lineWidth: 1.5)
                StatusDot(color: Tone.agent.color, size: 6, pulsing: true)
            case .ok:
                Circle().fill(Palette.fill)
                Image(systemName: "checkmark")
                    .icon(.micro, weight: .bold)
                    .foregroundStyle(Palette.textStrong)
            case .error:
                Circle().fill(Tone.failed.color)
                Image(systemName: "xmark")
                    .icon(.micro, weight: .bold)
                    .foregroundStyle(Palette.onPrimary)
            case .interrupted:
                Circle().strokeBorder(Palette.textFaint, lineWidth: 1.5)
                Capsule().fill(Palette.textFaint).frame(width: 6, height: 1.5)
            }
        }
        .frame(width: Self.size, height: Self.size)
        .transition(.opacity)
        .accessibilityHidden(true)
    }
}

// MARK: - Waiting

/// A dot going round a ring: the agent is waiting for something it
/// started and is not itself working. The pulse says "working"; this says
/// "the work is elsewhere". The ring is grey; the dot is the tone's.
struct OrbitMark: View {
    static let size: CGFloat = 14
    var tone: Tone = .agent
    /// One turn, in seconds: slow enough to read as waiting.
    var period: Double = 2.4
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            Circle().strokeBorder(Palette.fillStrong, lineWidth: 1.5)
            if reduceMotion {
                dot
            } else {
                TimelineView(.animation) { context in
                    let turn = context.date.timeIntervalSinceReferenceDate
                        .truncatingRemainder(dividingBy: period) / period
                    dot.rotationEffect(.degrees(turn * 360))
                }
            }
        }
        .frame(width: Self.size, height: Self.size)
        .accessibilityHidden(true)
    }

    /// The dot, on the ring at twelve o'clock.
    private var dot: some View {
        Circle()
            .fill(tone.color)
            .frame(width: 5, height: 5)
            .frame(maxHeight: .infinity, alignment: .top)
            .offset(y: -1.75)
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

// MARK: - A tag

/// A small capsule naming a kind: where an input came from ("CI",
/// "THREAD"), how a subagent started ("FORK"). Grey, like every badge.
struct Tag: View {
    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text.uppercased())
            .type(.monoTiny, weight: .semibold)
            .foregroundStyle(Palette.textSecondary)
            .lineLimit(1)
            .padding(.horizontal, Spacing.s)
            .padding(.vertical, Spacing.xxs)
            .background(Palette.fill, in: .capsule)
    }
}

// MARK: - A line that changes

/// One line of text that is replaced as news arrives (a process's last
/// line, a helper's latest call): the old line leaves upward as the new
/// one comes in from below. Under Reduce Motion they cross-fade.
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
                .transition(reduceMotion ? .opacity : .push(from: .bottom))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .clipped()
        .animation(Motion.disclose, value: key)
    }
}
