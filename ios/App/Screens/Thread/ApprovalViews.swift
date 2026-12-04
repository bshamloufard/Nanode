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
        VStack(alignment: .leading, spacing: 12) {
            Button(action: review) {
                VStack(alignment: .leading, spacing: 10) {
                    ResolutionHeader(resolution: state.resolution)
                    ApprovalTitle(state: state, size: 17)
                    if !state.details.isEmpty {
                        DetailRows(details: state.details, compact: true)
                    }
                    TrustNote(state: state)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(.rect)
            }
            .buttonStyle(.press(0.98))
            .disabled(!pending)
            .accessibilityHint(pending ? "Opens the decision" : "")

            if pending {
                HStack(spacing: 10) {
                    Button("Deny") { decide(false) }
                        .buttonStyle(SecondaryButtonStyle(height: 44, fullWidth: true))
                    Button("Approve") { decide(true) }
                        .buttonStyle(AmberFillButtonStyle())
                }
            }
        }
        .padding(16)
        .background(Palette.card, in: .rect(cornerRadius: 22, style: .continuous))
        .overlay {
            if pending {
                RoundedRectangle(cornerRadius: 22, style: .continuous)
                    .strokeBorder(Palette.amber.opacity(0.45), lineWidth: 1)
            }
        }
        .opacity(pending ? 1 : 0.85)
        .animation(.easeInOut(duration: 0.4), value: state.resolution)
    }
}

/// The decision sheet: an approval, up close.
struct DecisionSheet: View {
    let approval: ApprovalState
    let decide: (Bool) -> Void
    let takeOver: () -> Void
    let replyInstead: () -> Void
    let dismiss: () -> Void

    @State private var dragY: CGFloat = 0
    private var pending: Bool { approval.resolution == .pending }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Capsule()
                .fill(Color.white.opacity(0.25))
                .frame(width: 38, height: 5)
                .frame(maxWidth: .infinity)
                .padding(.top, 2)
                .accessibilityHidden(true)

            VStack(alignment: .leading, spacing: 10) {
                ResolutionHeader(resolution: approval.resolution)
                ApprovalTitle(state: approval, size: 22)
            }
            .padding(.horizontal, 6)

            if !approval.details.isEmpty {
                DetailRows(details: approval.details, compact: false)
            }
            TrustNote(state: approval)
                .padding(.horizontal, 6)

            if pending {
                VStack(spacing: 10) {
                    Button("Approve") { decide(true) }
                        .buttonStyle(PrimaryButtonStyle(height: 52))
                    HStack(spacing: 10) {
                        Button("Deny") { decide(false) }
                            .buttonStyle(SecondaryButtonStyle(height: 46))
                        Button("Take over the machine", action: takeOver)
                            .buttonStyle(AmberRingButtonStyle(height: 46))
                            .lineLimit(1)
                            .minimumScaleFactor(0.85)
                    }
                    Button("Reply instead", action: replyInstead)
                        .type(.rowTitle)
                        .foregroundStyle(Palette.text(0.6))
                        .frame(maxWidth: .infinity, minHeight: 44)
                        .buttonStyle(.press(0.95))
                }
            } else {
                Button("Close", action: dismiss)
                    .buttonStyle(SecondaryButtonStyle(height: 46, fullWidth: true))
            }
        }
        .padding(.horizontal, 16)
        .padding(.top, 10)
        .padding(.bottom, 26)
        // Darker than default glass: the sheet carries reading, not just controls.
        .glassEffect(.regular.tint(Color(hex: 0x1C1C20, opacity: 0.7)), in: .rect(cornerRadius: 40, style: .continuous))
        .shadow(color: .black.opacity(0.5), radius: 20, y: -10)
        .offset(y: max(0, dragY))
        .gesture(
            DragGesture(minimumDistance: 8)
                .onChanged { dragY = $0.translation.height }
                .onEnded { value in
                    if value.translation.height > 120 || value.predictedEndTranslation.height > 260 {
                        dismiss()
                    }
                    withAnimation(.spring(duration: 0.4, bounce: 0.25)) { dragY = 0 }
                }
        )
        .accessibilityAddTraits(.isModal)
        .accessibilityAction(.escape, dismiss)
    }
}

// MARK: - Shared pieces

/// "Needs your decision" while pending; how it was resolved after.
private struct ResolutionHeader: View {
    let resolution: ApprovalResolution

    var body: some View {
        HStack(spacing: 8) {
            switch resolution {
            case .pending:
                RingingDot()
                Text("Needs your decision").foregroundStyle(Palette.amber)
            case .approved:
                Image(systemName: "checkmark.circle.fill").foregroundStyle(Palette.green)
                Text("Approved").foregroundStyle(Palette.green)
            case .denied:
                Image(systemName: "xmark.circle.fill").foregroundStyle(Palette.red)
                Text("Denied").foregroundStyle(Palette.red)
            case .cancelled(let by):
                Image(systemName: "minus.circle").foregroundStyle(Palette.text(0.45))
                Text("Cancelled · \(by)").foregroundStyle(Palette.text(0.5))
            }
        }
        .type(.label, weight: .semibold)
        .accessibilityElement(children: .combine)
    }
}

/// The summary. For anything but an enforced push it reads as the agent's
/// own words: "The agent asks: …".
private struct ApprovalTitle: View {
    let state: ApprovalState
    let size: CGFloat

    var body: some View {
        if state.enforced {
            Text(state.summary)
                .type(.sheetTitle, size: size)
                .foregroundStyle(Palette.text)
                .fixedSize(horizontal: false, vertical: true)
        } else {
            VStack(alignment: .leading, spacing: 4) {
                Text("The agent asks:")
                    .type(.callout, weight: .regular)
                    .foregroundStyle(Palette.text(0.55))
                Text("“\(state.summary)”")
                    .type(.sheetTitle, weight: .semibold, size: size)
                    .foregroundStyle(Palette.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .accessibilityElement(children: .combine)
        }
    }
}

/// Labelled rows: repository, branch, commits; or the agent's details as data.
private struct DetailRows: View {
    let details: [ApprovalDetail]
    let compact: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(details.enumerated()), id: \.offset) { index, d in
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(d.label)
                        .type(.subtitle)
                        .foregroundStyle(Palette.text(0.5))
                        .frame(minWidth: 80, alignment: .leading)
                    Text(d.value)
                        .type(d.mono ? .mono : .subtitle, size: d.mono ? 13 : 14)
                        .foregroundStyle(Palette.text(0.9))
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .textSelection(.enabled)
                }
                .padding(.vertical, compact ? 6 : 10)
                .padding(.horizontal, compact ? 0 : 14)
                .accessibilityElement(children: .combine)
                if index < details.count - 1 && !compact {
                    Rectangle().fill(Palette.hairline).frame(height: 0.5).padding(.leading, 14)
                }
            }
        }
        .background {
            if !compact {
                RoundedRectangle(cornerRadius: 18, style: .continuous).fill(Color.white.opacity(0.05))
            }
        }
    }
}

/// Says plainly what Nanode does, or does not do, with this approval.
private struct TrustNote: View {
    let state: ApprovalState

    var body: some View {
        if state.resolution == .pending {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Image(systemName: state.enforced ? "lock.fill" : "text.bubble")
                    .font(.system(size: 11, weight: .semibold))
                    .accessibilityHidden(true)
                Text(state.enforced
                     ? "Nanode lets exactly this push through, once."
                     : "Written by the agent. Nanode doesn't check or enforce it.")
            }
            .type(.caption)
            .foregroundStyle(Palette.text(0.45))
            .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// Approve on the card: the user's colour, filled softly (the sheet's
/// Approve is the screen's primary).
private struct AmberFillButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .type(.button)
            .foregroundStyle(Palette.amber)
            .frame(maxWidth: .infinity, minHeight: 44)
            .background(Palette.amber.opacity(configuration.isPressed ? 0.26 : 0.16), in: .capsule)
            .modifier(PressEffect(isPressed: configuration.isPressed, scale: 0.95))
    }
}
