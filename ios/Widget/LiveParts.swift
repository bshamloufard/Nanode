import AppIntents
import SwiftUI
import WidgetKit

// The pieces every form of the activity is made of.

/// How the activity moves. iOS plays each change for the app, for two
/// seconds at most, and nothing moves between two changes.
///
/// What iOS does with a view between two updates, as measured:
/// - It knows a view again by an identity that is a string or a number. One
///   of any other type counts as new each time, and is faded out and in.
/// - It times a change by the `.animation(_:value:)` right outside the
///   `.transition`. A transition's own animation is not heard.
/// - It fades a running clock into itself, unless it is replaced outright
///   (`LiveClock`).
enum LiveMotion {
    /// The blocks going to their next place.
    static let mark: Animation = .timingCurve(0.45, 0, 0.1, 1, duration: 1.2)
    /// The words rolling up.
    static let words: Animation = .timingCurve(0.25, 0.9, 0.3, 1, duration: 0.8)
}

extension View {
    /// Gives way as a whole once `what` it shows is another: the old blurs
    /// out, then the new comes in.
    func swaps(by what: String) -> some View { modifier(Change(what: what, how: AnyTransition(.blurReplace))) }

    /// The same for a line of words, whose next comes up into its place. The
    /// old does not go up too: it would cross the line above.
    func rolls(by what: String) -> some View {
        modifier(Change(what: what, how: .asymmetric(insertion: .push(from: .bottom), removal: AnyTransition(.blurReplace))))
    }
}

private struct Change: ViewModifier {
    var what: String
    var how: AnyTransition
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        if reduceMotion {
            content.replaced(by: what)
        } else {
            content.id(what).transition(how).animation(LiveMotion.words, value: what)
        }
    }
}

private extension View {
    /// Another at once, with nothing in between. Only a view with no
    /// `.animation` of its own, not even nil, is left alone by iOS.
    func replaced(by what: String) -> some View { id(what).transition(.identity) }
}

/// The status mark, one beat further with every update.
struct LiveMark: View {
    var card: LiveCard?
    var size: CGFloat
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.isLuminanceReduced) private var isDimmed

    var body: some View {
        let state = card?.mark ?? .rest, beat = card?.beat ?? 0
        let loop = MarkOwner(id: card?.id ?? "").loop
        Group {
            if reduceMotion {
                StatusMarkFaces(pose: state.still(loop: loop), size: size).replaced(by: "\(state)")
            } else {
                StatusMarkFaces(pose: isDimmed ? state.still(loop: loop) : state.beat(beat, loop: loop), size: size)
                    .animation(isDimmed ? nil : LiveMotion.mark, value: Beat(state: state, count: beat, owner: card?.id))
            }
        }
        .accessibilityHidden(false)
        .accessibilityElement()
        .accessibilityLabel(card?.markWords ?? "Nanode")
    }

    private struct Beat: Equatable {
        var state: StatusMarkState, count: Int, owner: String?
    }
}

/// The corner opposite the title: how long it has run, or what else is so.
struct LiveClock: View {
    var card: LiveCard

    var body: some View {
        ZStack(alignment: .trailing) {
            switch card.clock {
            case .time(let since, let stopped):
                // Another each time it is drawn: one known again would fade
                // into itself.
                time(from: since, stopped: stopped).replaced(by: UUID().uuidString)
            case .words(let words): Text(words).lineLimit(1)
            case .none: EmptyView()
            }
        }
        .swaps(by: card.clock.isTime ? "time" : "words")
    }

    /// A running clock takes all the width it is offered, so it is laid
    /// over the widest time it can come to before the next update.
    private func time(from since: Date, stopped: Date?) -> some View {
        let end = since.addingTimeInterval(24 * 3600)
        let seconds = (stopped ?? Date.now.addingTimeInterval(5 * 60)).timeIntervalSince(since)
        return Text(seconds < 600 ? "0:00" : seconds < 3600 ? "00:00" : "0:00:00")
            .hidden()
            .overlay(alignment: .trailing) {
                Text(timerInterval: since...end, pauseTime: stopped, countsDown: false)
                    .multilineTextAlignment(.trailing)
            }
            .monospacedDigit()
            .lineLimit(1)
    }
}

extension LiveCard.Clock {
    var isTime: Bool {
        if case .time = self { true } else { false }
    }
}

/// What has just happened, what is happening, and the exact thing asked.
///
/// They roll: when the next thing starts, each line blurs out and the next
/// comes up into its place.
struct LiveWords: View {
    var card: LiveCard
    /// The lines there is room for.
    var room = 3
    var showsSmall = true

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xxs) {
            // Each line has its place even when empty. With a line more or
            // less, iOS would fade the old words through the new.
            if showsSmall {
                Group {
                    if let small = card.small { SmallLine(line: small) } else { Color.clear.frame(height: 0) }
                }
                .rolls(by: card.small?.id ?? "")
            }
            Text(card.big)
                .type(.glance)
                .foregroundStyle(Palette.text)
                .lineLimit(bigLines)
                .minimumScaleFactor(0.8)
                .rolls(by: card.big)
                // Where room is short, what is under it gets smaller first.
                .layoutPriority(1)
            Group {
                if let detail = card.detail { DetailLine(detail: detail) } else { Color.clear.frame(height: 0) }
            }
            .lineLimit(detailLines)
            .swaps(by: card.detail?.text ?? "")
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }

    /// What is under it and above it leaves it one line or two.
    private var bigLines: Int {
        let others = detailLines + (showsSmall && card.small != nil ? 2 : 0)
        return min(2, max(1, room - others))
    }

    private var detailLines: Int {
        guard let detail = card.detail else { return 0 }
        return min(room - 1, detail.text.count > LiveCard.codeLine ? 2 : 1)
    }
}

private struct SmallLine: View {
    var line: LiveCard.Line

    var body: some View {
        HStack(spacing: Spacing.xs) {
            switch line {
            case .did(let words):
                Image(systemName: "checkmark").icon(.micro)
                Text(words)
            case .plain(let words): Text(words)
            case .lastHeard(let date):
                Text("Last heard from \(Text(.currentDate, format: .reference(to: date, allowedFields: [.minute, .hour])))")
            }
        }
        .type(.callout, weight: .regular)
        .foregroundStyle(Palette.textSecondary)
        .lineLimit(1)
    }
}

private struct DetailLine: View {
    var detail: LiveCard.Detail

    var body: some View {
        switch detail {
        case .code(let code): Text(code).type(.mono).foregroundStyle(Palette.textStrong).minimumScaleFactor(0.7)
        case .words(let words): Text(words).type(.callout, weight: .regular).foregroundStyle(Palette.textStrong)
        }
    }
}

// MARK: - Buttons

struct LiveButtons: View {
    var card: LiveCard

    var body: some View {
        // One set gives way to the next as a whole, whether of two or one.
        let set = card.buttons.map(\.title).joined(separator: ", ")
        HStack(spacing: Spacing.s) {
            ForEach(Array(card.buttons.enumerated()), id: \.offset) { _, button in
                LiveButtonView(button: button, thread: card.id, isPrimary: button == primary)
            }
        }
        .swaps(by: set)
    }

    /// The last of two is the one that goes on; alone, only the way to a
    /// thread that is over.
    private var primary: LiveButton? {
        switch card.buttons.last {
        case .reply: nil
        case let last: last
        }
    }
}

private struct LiveButtonView: View {
    var button: LiveButton
    var thread: String
    var isPrimary: Bool

    var body: some View {
        Group {
            switch button {
            case .stop(let turn): Button(intent: AskToStopIntent(thread: thread, turn: turn)) { label }
            case .keepGoing: Button(intent: KeepGoingIntent()) { label }
            case .reallyStop(let turn): Button(intent: StopIntent(thread: thread, turn: turn)) { label }
            case .deny(let approval): Button(intent: DenyIntent(thread: thread, approval: approval)) { label }
            case .approve(let approval): Button(intent: ApproveIntent(thread: thread, approval: approval)) { label }
            case .reply: link(.reply)
            case .open, .review: link(.thread)
            case .artifact(let id, _): link(.artifact(id))
            }
        }
        .buttonStyle(.plain)
    }

    private func link(_ place: LiveLink.Place) -> some View {
        Link(destination: LiveLink(threadID: thread, place: place).url) { label }
    }

    private var label: some View {
        Text(button.title)
            .type(.button)
            .foregroundStyle(isPrimary ? Palette.onPrimary : Palette.text)
            .lineLimit(1)
            .minimumScaleFactor(0.8)
            .frame(maxWidth: .infinity)
            .frame(height: LiveLayout.button)
            .background(isPrimary ? Palette.text : Palette.fill, in: .capsule)
    }
}
