import SwiftUI

// Approvals. Only a push to the default branch is enforced by Nanode (it
// lets exactly that push through, once); every other kind is the agent's
// own request and must never look verified. Approve and deny happen only on
// an explicit tap on the card or the sheet.

/// The approval in the timeline.
struct ApprovalCard: View {
    let state: ApprovalState
    let decide: (Bool) -> Void
    let review: () -> Void

    private var pending: Bool { state.resolution == .pending }

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            Button(action: review) {
                VStack(alignment: .leading, spacing: Spacing.s) {
                    ResolutionLabel(resolution: state.resolution)
                    ApprovalTitle(state: state, settled: !pending)
                    if !state.details.isEmpty {
                        FactRows(facts: state.facts, settled: !pending)
                    }
                    TrustNote(state: state)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            // Settled, it is a record: quieter greys, and nothing fades.
            .buttonStyle(.press(.row, dimsWhenDisabled: false))
            .disabled(!pending)
            .accessibilityHint(pending ? "Opens the decision" : "")

            if pending {
                HStack(spacing: Spacing.s) {
                    Button("Deny") { decide(false) }
                        .buttonStyle(.action(.secondary, fullWidth: true))
                    Button("Approve") { decide(true) }
                        .buttonStyle(.action(.primary, fullWidth: true))
                }
            }
        }
        // A card like any other: that it waits for the user is said by its
        // label's ringing mark and by its being the one with buttons.
        .card(padding: Layout.cardPadding)
        .animation(Motion.tone, value: state.resolution)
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
            detail: pending ? approval.trust : approval.resolution.words)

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

/// "Needs your decision" while pending; how it was resolved after.
private struct ResolutionLabel: View {
    let resolution: ApprovalResolution

    var body: some View {
        StatusLabel(resolution.words, tone: resolution.tone, mark: .status(resolution.mark))
    }
}

private extension ApprovalResolution {
    var words: String {
        switch self {
        case .pending: "Needs your decision"
        case .approved: "Approved"
        case .denied: "Denied"
        case .cancelled(let by): "Cancelled · \(by)"
        }
    }

    var tone: Tone {
        switch self {
        case .pending: .user
        case .approved: .done
        case .denied: .failed
        case .cancelled: .idle
        }
    }

    var mark: StatusMarkState {
        switch self {
        case .pending: .ask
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
    /// Decided already, in the timeline: a record, one step quieter.
    var settled = false

    var body: some View {
        if state.enforced {
            Text(state.heading)
                .type(.headline, weight: .bold)
                .foregroundStyle(settled ? Palette.textSecondary : Palette.text)
                .fixedSize(horizontal: false, vertical: true)
        } else {
            VStack(alignment: .leading, spacing: Spacing.xs) {
                Text("The agent asks:")
                    .type(.callout, weight: .regular)
                    .foregroundStyle(settled ? Palette.textTertiary : Palette.textSecondary)
                Text(state.heading)
                    .type(.headline, weight: .semibold)
                    .foregroundStyle(settled ? Palette.textSecondary : Palette.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .accessibilityElement(children: .combine)
        }
    }
}

/// Says plainly what Nanode does, or does not do, with this approval.
private struct TrustNote: View {
    let state: ApprovalState

    var body: some View {
        if state.resolution == .pending {
            HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
                Image(systemName: state.enforced ? "lock.fill" : "text.bubble")
                    .icon(.micro)
                    .accessibilityHidden(true)
                Text(state.trust)
            }
            .type(.caption)
            .foregroundStyle(Palette.textTertiary)
            .fixedSize(horizontal: false, vertical: true)
        }
    }
}
