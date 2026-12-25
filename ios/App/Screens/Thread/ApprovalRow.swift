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
        Text(
            state.enforced
                ? "Nanode lets exactly this push through, once."
                : "Written by the agent. Nanode doesn't check or enforce it."
        )
        .type(.caption)
        .foregroundStyle(Palette.textTertiary)
        .fixedSize(horizontal: false, vertical: true)
    }
}

private extension ApprovalAnswer {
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
