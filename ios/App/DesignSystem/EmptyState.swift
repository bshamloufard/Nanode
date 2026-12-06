import SwiftUI

/// What a place shows when it has nothing to show: a mark (a symbol, or a
/// spinner while it waits), a title, a line of detail, and whatever can be
/// done about it. One look for the machine's screen, the workspace, the
/// artifact viewer and every other "nothing here".
struct EmptyState<Actions: View>: View {
    let mark: EmptyMark
    let title: String
    var detail: String?
    @ViewBuilder var actions: Actions

    var body: some View {
        VStack(spacing: Spacing.m) {
            switch mark {
            case .symbol(let name):
                Image(systemName: name)
                    .icon(.hero)
                    .foregroundStyle(Palette.textTertiary)
                    .accessibilityHidden(true)
            case .progress:
                Spinner(.regular)
            }
            VStack(spacing: Spacing.xs) {
                if !title.isEmpty {
                    Text(title)
                        .type(.headline, weight: .semibold)
                        .foregroundStyle(Palette.text)
                }
                if let detail {
                    Text(detail)
                        .type(.subtitle)
                        .foregroundStyle(Palette.textSecondary)
                }
            }
            .multilineTextAlignment(.center)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityElement(children: .combine)
            actions
        }
        .padding(.horizontal, Spacing.xxl)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// An empty state's mark: a symbol, or a spinner while it waits.
enum EmptyMark: Equatable {
    case symbol(String)
    case progress
}

extension EmptyState where Actions == EmptyView {
    init(mark: EmptyMark, title: String, detail: String? = nil) {
        self.init(mark: mark, title: title, detail: detail) { EmptyView() }
    }
}
