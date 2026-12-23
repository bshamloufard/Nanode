import SwiftUI

/// The floating header every full-screen place shares: a leading control,
/// a centred title, and trailing controls, each on its own piece of glass.
/// With no trailing controls the title still centres.
struct ScreenHeader<Leading: View, Trailing: View>: View {
    var title: String?
    /// A plain line under the title that says more about it.
    var detail: String?
    /// The page scrolls under the header, so the title needs glass of its
    /// own to be read. A place that stands still (the machine) has the
    /// words alone.
    var overContent = true
    @ViewBuilder var leading: Leading
    @ViewBuilder var trailing: Trailing

    var body: some View {
        HStack(spacing: Spacing.s) {
            leading
            middle
            trailing
        }
        .headerInsets()
    }

    private var middle: some View {
        VStack(spacing: Spacing.xxs) {
            if let title { HeaderTitle(title: title) }
            if let detail { Text(detail).headerStatusType().minimumScaleFactor(0.7) }
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(title == nil ? [] : .isHeader)
        .modifier(HeaderGlass(isShown: title != nil && overContent))
        // It grows and shrinks around its middle.
        .frame(maxWidth: .infinity)
        .animation(Motion.refit, value: title)
    }
}

extension View {
    /// Where a header's row stands on its place.
    func headerInsets() -> some View {
        padding(.horizontal, Layout.edge)
            .padding(.top, Layout.edgeVertical)
            .padding(.bottom, Spacing.s)
    }
}

struct HeaderTitle: View {
    let title: String

    var body: some View {
        ZStack(alignment: .leading) {
            Text(title)
                .type(.rowTitle, weight: .semibold)
                .foregroundStyle(Palette.text)
                .lineLimit(1)
                .id(title)
                .transition(.fittedWords)
        }
    }
}

private struct HeaderGlass: ViewModifier {
    let isShown: Bool

    func body(content: Content) -> some View {
        if isShown { content.headerPill(interactive: false) } else { content }
    }
}

/// What is going on, under a header's title.
struct HeaderWords: View {
    /// The words at a moment. Asked again every second while they count.
    let text: (Date) -> String
    var counts = false

    var body: some View {
        ZStack(alignment: .leading) {
            if counts {
                TimelineView(.periodic(from: .now, by: 1)) { context in line(context.date) }
                    .transition(.fittedWords)
            } else {
                line(.now)
                    .id(text(.now))
                    .transition(.fittedWords)
            }
        }
        .animation(Motion.refit, value: counts ? nil : text(.now))
    }

    private func line(_ now: Date) -> some View {
        Text(text(now)).headerStatusType()
    }
}

private extension Text {
    /// The words under a header's title.
    func headerStatusType() -> some View {
        type(.caption, weight: .medium)
            .monospacedDigit()
            .foregroundStyle(Palette.textSecondary)
            .lineLimit(1)
    }
}

/// Stands where a header has no trailing control, so the title centres.
struct HeaderSpacer: View {
    var body: some View {
        Color.clear.frame(width: Layout.tapTarget, height: Layout.tapTarget)
    }
}

extension ScreenHeader where Trailing == HeaderSpacer {
    init(
        title: String? = nil, detail: String? = nil, @ViewBuilder leading: () -> Leading
    ) {
        self.init(title: title, detail: detail, leading: leading, trailing: { HeaderSpacer() })
    }
}
