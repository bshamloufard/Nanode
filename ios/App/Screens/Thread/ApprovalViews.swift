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
                    ApprovalTitle(state: state, style: .headline, settled: !pending)
                    if !state.details.isEmpty {
                        DetailRows(details: state.details, compact: true, settled: !pending)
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
/// `bottomSheet`, which brings the chrome.
struct DecisionSheet: View {
    let approval: ApprovalState
    let decide: (Bool) -> Void
    let takeOver: () -> Void
    let replyInstead: () -> Void
    let dismiss: () -> Void

    private var pending: Bool { approval.resolution == .pending }

    var body: some View {
        SheetHeading(status: ResolutionLabel(resolution: approval.resolution).label) {
            ApprovalTitle(state: approval, style: .sheetTitle)
        }

        if !approval.details.isEmpty {
            DetailRows(details: approval.details, compact: false)
        }
        TrustNote(state: approval)
            .padding(.horizontal, Spacing.xs)

        if pending {
            VStack(spacing: Spacing.xs) {
                Button("Approve") { decide(true) }
                    .buttonStyle(.action(.primary, size: .large))
                HStack(spacing: Spacing.s) {
                    Button("Deny") { decide(false) }
                        .buttonStyle(.action(.secondary))
                    Button("Take over the machine", action: takeOver)
                        .buttonStyle(.action(.secondary, fullWidth: true))
                        .minimumScaleFactor(0.85)
                }
                Button("Reply instead", action: replyInstead)
                    .buttonStyle(.action(.plain, fullWidth: true))
            }
        } else {
            Button("Close", action: dismiss)
                .buttonStyle(.action(.secondary, fullWidth: true))
        }
    }
}

// MARK: - Shared pieces

/// "Needs your decision" while pending; how it was resolved after.
private struct ResolutionLabel: View {
    let resolution: ApprovalResolution

    var label: StatusLabel {
        switch resolution {
        case .pending: StatusLabel("Needs your decision", tone: .user, mark: .ringing)
        case .approved: StatusLabel("Approved", tone: .done, mark: .symbol("checkmark.circle.fill"))
        case .denied: StatusLabel("Denied", tone: .failed, mark: .symbol("xmark.circle.fill"))
        case .cancelled(let by):
            StatusLabel("Cancelled · \(by)", tone: .idle, mark: .symbol("minus.circle"))
        }
    }

    var body: some View { label }
}

/// The summary. For anything but an enforced push it reads as the agent's
/// own words: "The agent asks: …".
private struct ApprovalTitle: View {
    let state: ApprovalState
    /// `.headline` on the card, `.sheetTitle` on the sheet.
    let style: TypeStyle
    /// Decided already, in the timeline: a record, one step quieter.
    var settled = false

    var body: some View {
        if state.enforced {
            Text(state.summary)
                .type(style, weight: .bold)
                .foregroundStyle(settled ? Palette.textSecondary : Palette.text)
                .fixedSize(horizontal: false, vertical: true)
        } else {
            VStack(alignment: .leading, spacing: Spacing.xs) {
                Text("The agent asks:")
                    .type(.callout, weight: .regular)
                    .foregroundStyle(settled ? Palette.textTertiary : Palette.textSecondary)
                Text("“\(state.summary)”")
                    .type(style, weight: .semibold)
                    .foregroundStyle(settled ? Palette.textSecondary : Palette.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .accessibilityElement(children: .combine)
        }
    }
}

/// Labelled rows: repository, branch, commits; or the agent's details as
/// data. Compact on the card; in a panel on the sheet.
private struct DetailRows: View {
    let details: [ApprovalDetail]
    let compact: Bool
    /// One step quieter, with its title (`ApprovalTitle.settled`).
    var settled = false

    var body: some View {
        let rows = VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(details.enumerated()), id: \.offset) { index, d in
                if index > 0 && !compact { RowDivider() }
                HStack(alignment: .firstTextBaseline, spacing: Spacing.m) {
                    Text(d.label)
                        .type(.subtitle)
                        .foregroundStyle(settled ? Palette.textTertiary : Palette.textSecondary)
                        .frame(minWidth: 80, alignment: .leading)
                    Text(d.value)
                        .type(d.mono ? .mono : .callout, weight: .regular)
                        .foregroundStyle(settled ? Palette.textSecondary : Palette.textStrong)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .textSelection(.enabled)
                }
                .padding(.vertical, compact ? Spacing.xs : Spacing.m)
                .padding(.horizontal, compact ? 0 : Layout.cardPadding)
                .accessibilityElement(children: .combine)
            }
        }
        if compact { rows } else { rows.panel(padding: 0) }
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
                Text(state.enforced
                     ? "Nanode lets exactly this push through, once."
                     : "Written by the agent. Nanode doesn't check or enforce it.")
            }
            .type(.caption)
            .foregroundStyle(Palette.textTertiary)
            .fixedSize(horizontal: false, vertical: true)
        }
    }
}
