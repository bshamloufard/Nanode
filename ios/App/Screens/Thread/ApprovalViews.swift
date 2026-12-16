import SwiftUI

// Approvals. Only a push to the default branch is enforced by Nanode (it
// lets exactly that push through, once); every other kind is the agent's
// own request and must never look verified. Approve and deny happen only on
// an explicit tap on the card or the sheet.

/// The approval in the timeline. While it waits for the user it is the one
/// card with buttons; once it is settled it is a line of the story, with
/// what was asked a tap away.
struct ApprovalRow: View {
    let state: ApprovalState
    let decide: (Bool) -> Void
    let review: () -> Void

    var body: some View {
        if state.resolution == .pending {
            card.transition(.words)
        } else {
            MomentRow(text: "\(state.resolution.words) · \(state.heading)", action: review) {
                StatusMark(state: state.resolution.mark, size: 16)
                    .frame(width: 16, height: 16)
                    .besideWords()
            }
            .accessibilityHint("Shows what was asked")
            .transition(.words)
        }
    }

    private var card: some View {
        VStack(alignment: .leading, spacing: Spacing.l) {
            Button(action: review) {
                VStack(alignment: .leading, spacing: Spacing.m) {
                    StatusLabel(state.resolution.words, tone: .user, mark: .status(state.resolution.mark))
                    ApprovalTitle(state: state)
                    if !state.details.isEmpty { FactRows(facts: state.facts) }
                    TrustNote(state: state)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .buttonStyle(.press(.row))
            .accessibilityHint("Opens the decision")

            HStack(spacing: Spacing.s) {
                Button("Deny") { decide(false) }
                    .buttonStyle(.action(.secondary, fullWidth: true))
                Button("Approve") { decide(true) }
                    .buttonStyle(.action(.primary, fullWidth: true))
            }
        }
        // A card like any other: that it waits for the user is said by its
        // label's ringing mark and by its being the one with buttons.
        .card(padding: Layout.cardPadding)
    }
}

/// The decision sheet's content: an approval, up close. Presented with
/// `bottomSheet`, which brings the chrome. It asks one thing: approve or
/// deny, or neither and reply.
struct DecisionSheet: View {
    let approval: ApprovalState
    let decide: (Bool) -> Void
    let replyInstead: () -> Void

    private var pending: Bool { approval.resolution == .pending }

    var body: some View {
        SheetHeading(
            mark: approval.resolution.mark,
            title: approval.heading,
            detail: pending ? approval.trust : approval.resolution.account)

        if !approval.details.isEmpty {
            FactRows(facts: approval.facts)
        }

        if pending {
            VStack(spacing: Spacing.xs) {
                HStack(spacing: Spacing.s) {
                    Button("Deny") { decide(false) }
                        .buttonStyle(.action(.secondary, size: .large))
                    Button("Approve") { decide(true) }
                        .buttonStyle(.action(.primary, size: .large))
                }
                Button("Reply instead", action: replyInstead)
                    .buttonStyle(.action(.plain, fullWidth: true))
            }
        }
    }
}

// MARK: - Shared pieces

private extension ApprovalResolution {
    var words: String {
        switch self {
        case .pending: "Needs your decision"
        case .sending(approved: true): "Approving…"
        case .sending(approved: false): "Denying…"
        case .approved: "Approved"
        case .denied: "Denied"
        case .cancelled: "Cancelled"
        }
    }

    /// The same in full, where there is room for how.
    var account: String {
        if case .cancelled(let how) = self { return "Cancelled \(how)" }
        return words
    }

    var mark: StatusMarkState {
        switch self {
        case .pending: .ask
        case .sending: .boot
        case .approved: .done
        case .denied: .fail
        case .cancelled: .stop
        }
    }
}

private extension ApprovalState {
    /// The summary; in quotes when it is the agent's own words.
    var heading: String { enforced ? summary : "“\(summary)”" }

    /// Repository, branch, commits; or the agent's details, as data.
    var facts: [(label: String, value: String, mono: Bool)] {
        details.map { ($0.label, $0.value, $0.mono) }
    }

    /// What Nanode does, or does not do, with it.
    var trust: String {
        enforced
            ? "Nanode lets exactly this push through, once."
            : "Written by the agent. Nanode doesn't check or enforce it."
    }
}

/// The summary. For anything but an enforced push it reads as the agent's
/// own words: "The agent asks: …".
private struct ApprovalTitle: View {
    let state: ApprovalState

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            if !state.enforced {
                Text("The agent asks:")
                    .type(.callout, weight: .regular)
                    .foregroundStyle(Palette.textSecondary)
            }
            Text(state.heading)
                .type(.headline, weight: .semibold)
                .foregroundStyle(Palette.text)
                .fixedSize(horizontal: false, vertical: true)
        }
        .multilineTextAlignment(.leading)
        .accessibilityElement(children: .combine)
    }
}

/// Says plainly what Nanode does, or does not do, with this approval.
private struct TrustNote: View {
    let state: ApprovalState

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
            Image(systemName: state.enforced ? "lock.fill" : "text.bubble")
                .icon(.micro)
                .accessibilityHidden(true)
            Text(state.trust)
                .multilineTextAlignment(.leading)
        }
        .type(.caption)
        .foregroundStyle(Palette.textTertiary)
        .fixedSize(horizontal: false, vertical: true)
    }
}
