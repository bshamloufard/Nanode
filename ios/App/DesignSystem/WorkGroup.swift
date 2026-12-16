import SwiftUI

/// The gutter for work inside a conversation. Keep the status mark, the
/// disclosure icon and the line connecting related calls on one axis.
enum WorkLayout {
    static let gutter = Spacing.xl
    static let inset = gutter + Spacing.s
    static let rowPadding = (Layout.tapTarget - gutter) / 2
}

struct WorkGlyph: View {
    let name: String

    var body: some View {
        Image(systemName: name)
            .icon(.medium, weight: .regular)
            .foregroundStyle(Palette.textTertiary)
            .frame(width: WorkLayout.gutter)
            .accessibilityHidden(true)
    }
}

/// A right arrow opens another view. The same arrow turns down for
/// content revealed in place.
struct WorkChevron: View {
    var expanded = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Image(systemName: "chevron.right")
            .icon(.micro)
            .foregroundStyle(Palette.textFaint)
            .rotationEffect(.degrees(expanded ? 90 : 0))
            .transaction { if reduceMotion { $0.animation = nil } }
            .accessibilityHidden(true)
    }
}

/// A secondary disclosure for a thought or an assignment.
struct WorkGroup<Content: View>: View {
    let symbol: String
    let title: String
    var canExpand = true
    @State var expanded: Bool
    @ViewBuilder var content: () -> Content
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            WorkHeading(symbol: symbol, title: title, expanded: expanded, canExpand: canExpand) {
                withAnimation(reduceMotion ? nil : Motion.disclose) { expanded.toggle() }
            }

            if expanded && canExpand {
                content().transition(.opacity)
            }
        }
    }
}

/// Sibling rows share a continuous line, broken around each mark. It
/// grows with wrapped text and any detail opened beneath the row.
struct WorkRow<Label: View, Detail: View>: View {
    let status: StepStatus
    let first: Bool
    let last: Bool
    var enabled = true
    let action: () -> Void
    @ViewBuilder var label: Label
    @ViewBuilder var detail: Detail

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button(action: action) {
                HStack(alignment: .top, spacing: Spacing.s) {
                    StepMark(status: status)
                        .frame(width: WorkLayout.gutter, height: WorkLayout.gutter)
                    label.frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(.vertical, WorkLayout.rowPadding)
            }
            .buttonStyle(.press(.row, dimsWhenDisabled: false))
            .disabled(!enabled)
            detail.padding(.leading, WorkLayout.inset)
        }
        .background(alignment: .leading) {
            VStack(spacing: 0) {
                line(visible: !first).frame(height: WorkLayout.rowPadding - Spacing.xs)
                Color.clear.frame(height: WorkLayout.gutter + 2 * Spacing.xs)
                line(visible: !last)
            }
            .frame(width: WorkLayout.gutter)
            .allowsHitTesting(false)
        }
    }

    private func line(visible: Bool) -> some View {
        Rectangle().fill(visible ? Palette.fillStrong : Color.clear).frame(width: 1)
    }
}

/// The same disclosure at both depths. Counts describe the work, never
/// its outcome. A failed attempt can belong to a successful response.
struct WorkHeading: View {
    let symbol: String
    let title: String
    var statuses: [StepStatus] = []
    var detail: String?
    let expanded: Bool
    var canExpand = true
    let action: () -> Void

    var body: some View {
        let summary = statuses.contains { $0 != .ok } ? statuses.workSummary : nil
        Button(action: action) {
            HStack(spacing: Spacing.s) {
                WorkGlyph(name: symbol)
                Text(title).type(.callout).foregroundStyle(Palette.textStrong).layoutPriority(1)
                if let summary {
                    Text("·  \(summary)").type(.subtitle).foregroundStyle(Palette.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
                if let detail {
                    Text(detail).type(.subtitle).foregroundStyle(Palette.textTertiary)
                        .multilineTextAlignment(.trailing)
                }
                if canExpand { WorkChevron(expanded: expanded) }
            }
            .monospacedDigit()
            .multilineTextAlignment(.leading)
            .frame(minHeight: Layout.tapTarget)
            .contentShape(Rectangle())
        }
        .buttonStyle(.press(.row))
        .disabled(!canExpand)
        .accessibilityLabel([title, summary, detail].compactMap { $0 }.joined(separator: ", "))
        .accessibilityValue(canExpand ? (expanded ? "Expanded" : "Collapsed") : "")
    }
}
