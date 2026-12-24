import SwiftUI

// Approvals. Only a push to the default branch is enforced by Nanode (it
// lets exactly that push through, once); every other kind is the agent's
// own request and must never look verified. Approve and deny happen only on
// an explicit tap under the question, while it is on the screen.

/// The approval in the timeline. While it waits for the user it is a
/// question on the page, and its answers stand where the composer was
/// (`AnswerBar`). Once it is settled it is a line of the story, which opens
/// to what was asked.
struct ApprovalRow: View {
    let state: ApprovalState
    let page: ThreadPage
    let isOpen: Bool
    let toggle: () -> Void
    let replyInstead: () -> Void

    var body: some View {
        if state.resolution == .pending {
            question.transition(.words)
        } else {
            VStack(alignment: .leading, spacing: 0) {
                MomentRow(text: "\(state.resolution.words) · \(state.heading)", isOpen: isOpen, action: toggle)
                    .accessibilityHint(isOpen ? "Hides what was asked" : "Shows what was asked")
                Blind {
                    if isOpen {
                        VStack(alignment: .leading, spacing: Spacing.m) {
                            facts
                            note
                        }
                        .padding(.leading, WorkRail.inset)
                        .padding(.bottom, TimelineLayout.hold)
                        .transition(.opacity)
                    }
                }
            }
            .transition(.words)
        }
    }

    private var question: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                if !state.enforced {
                    Text("The agent asks:")
                        .type(.callout, weight: .regular)
                        .foregroundStyle(Palette.textSecondary)
                }
                Text(state.enforced ? state.summary : state.heading)
                    .type(.sheetTitle)
                    .foregroundStyle(Palette.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            facts
            note
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .onGeometryChange(for: Place.self) { proxy in
            let frame = proxy.frame(in: .scrollView)
            return Place(top: frame.minY, bottom: frame.maxY, height: proxy.bounds(of: .scrollView)?.height ?? 0)
        } action: { place in
            page.questionStands(state.id, at: place.top, to: place.bottom, height: place.height)
        }
        // Under the question and not a part of it: it need not have been
        // seen for the question to be read.
        .padding(.bottom, Layout.tapTarget)
        .overlay(alignment: .bottomLeading) {
            Button("Reply instead", action: replyInstead)
                .type(.label)
                .foregroundStyle(Palette.textSecondary)
                .frame(minHeight: Layout.tapTarget)
                .contentShape(.rect)
                .buttonStyle(.press())
        }
    }

    private nonisolated struct Place: Equatable {
        var top: CGFloat, bottom: CGFloat, height: CGFloat
    }

    @ViewBuilder
    private var facts: some View {
        if !state.details.isEmpty {
            FactRows(facts: state.details.map { ($0.label, $0.value, $0.mono) })
        }
    }

    /// Says plainly what Nanode does, or does not do, with this approval.
    private var note: some View {
        Text(state.enforced
            ? "Nanode lets exactly this push through, once."
            : "Written by the agent. Nanode doesn't check or enforce it.")
            .type(.caption)
            .foregroundStyle(Palette.textTertiary)
            .fixedSize(horizontal: false, vertical: true)
    }
}

private extension ApprovalResolution {
    var words: String {
        switch self {
        case .pending: "Needs your decision"
        case .sending(approved: true): "Approving…"
        case .sending(approved: false): "Denying…"
        case .approved: "Approved"
        case .denied: "Denied"
        case .cancelled(let how): "Cancelled \(how)"
        }
    }
}

private extension ApprovalState {
    /// The summary; in quotes when it is the agent's own words.
    var heading: String { enforced ? summary : "“\(summary)”" }
}

// MARK: - The answers

/// Deny and Approve, for the question on the page.
struct Answers {
    let approvalID: String
    let decide: (_ approve: Bool) -> Void
}

/// The composer, which makes way for the answers while a question asks for
/// them: it narrows into Deny, and its round button widens into Approve.
/// The composer stays under them, with what was being written.
struct AnswerBar<Composer: View>: View {
    let answers: Answers?
    @ViewBuilder let composer: Composer

    /// How long the words take to come, and how long they must then have
    /// stood before a tap counts: Approve stands where Stop was, and a tap
    /// meant for one must never do the other.
    static var wordsAfter: Duration { .milliseconds(440) }
    static var takesTapsAfter: Duration { wordsAfter + Motion.guardDelay }
    /// They come once the composer has made most of its way.
    private static var words: Animation { .easeOut(duration: 0.24).delay(0.2) }
    /// The composer takes no tap until the answers are back in it.
    private static var wayBack: Duration { .milliseconds(450) }

    @State private var asked: (id: String, since: ContinuousClock.Instant)?
    /// The answers stand there, or are on their way back into the composer.
    @State private var isCovered = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let isAsking = answers != nil, covers = isAsking || isCovered
        AnswerLayout(open: isAsking ? 1 : 0) {
            composer
                .environment(\.composerCover, isAsking ? .whole : isCovered ? .going : .none)
                .overlay {
                    if isAsking { answer("Deny", approve: false) }
                }
            Capsule()
                .fill(Palette.text)
                .overlay {
                    if isAsking { answer("Approve", approve: true) }
                }
                // It stands for the round button until it is where that is.
                .opacity(covers ? 1 : 0)
                .animation(covers ? nil : Motion.cover, value: covers)
                .allowsHitTesting(covers)
        }
        .animation(reduceMotion ? nil : .spring(Motion.answers), value: isAsking)
        .task(id: isAsking) {
            // A second tap on Approve must not stop what it let go on.
            if !isAsking { try? await Task.sleep(for: Self.wayBack) }
            if !Task.isCancelled { isCovered = isAsking }
        }
        .onChange(of: answers?.approvalID, initial: true) { _, id in
            asked = id.map { ($0, .now) }
        }
        .sensoryFeedback(.impact(weight: .light), trigger: isAsking) { $1 }
    }

    private func answer(_ word: String, approve: Bool) -> some View {
        Button {
            guard let answers, let asked, asked.id == answers.approvalID, asked.since.duration(to: .now) >= Self.takesTapsAfter else { return }
            answers.decide(approve)
        } label: {
            Text(word)
                .type(.headline, weight: .semibold)
                .foregroundStyle(approve ? Palette.onPrimary : Palette.text)
                .lineLimit(1)
                .minimumScaleFactor(0.7)
                .padding(.horizontal, Spacing.m)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .contentShape(.capsule)
        }
        .buttonStyle(.press())
        .transition(.asymmetric(
            insertion: .focus.animation(Self.words),
            removal: .focus.animation(Motion.swapOut)))
    }
}

/// The composer at its full width, or the two answers side by side.
private struct AnswerLayout: SwiftUI.Layout {
    /// 0 the composer … 1 the answers.
    var open: CGFloat

    private static let gap = Spacing.sm
    /// The composer's round button.
    private static let round: CGFloat = 39

    var animatableData: CGFloat {
        get { open }
        set { open = newValue }
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let bar = subviews[0].sizeThatFits(proposal)
        return CGSize(width: proposal.width ?? bar.width, height: bar.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let half = (bounds.width - Self.gap) / 2
        subviews[0].place(
            at: bounds.origin, proposal: ProposedViewSize(width: bounds.width + (half - bounds.width) * open, height: bounds.height))
        // Out of the middle of the round button, in the bar's last line.
        let inset = Layout.barInset + (Layout.tapTarget - Self.round) / 2
        let width = Self.round + (half - Self.round) * open, height = Self.round + (Layout.barHeight - Self.round) * open
        subviews[1].place(
            at: CGPoint(x: bounds.maxX - inset * (1 - open), y: bounds.maxY - inset * (1 - open)), anchor: .bottomTrailing,
            proposal: ProposedViewSize(width: width, height: height))
    }
}

/// Whether something stands where the composer does.
enum ComposerCover {
    case none
    /// Its words are back, and it takes no taps yet.
    case going
    case whole
}

extension EnvironmentValues {
    @Entry var composerCover = ComposerCover.none
}
