import SwiftUI

/// The floating header every full-screen place shares: a leading control,
/// a centred title, and trailing controls, each on its own piece of glass.
/// With no trailing controls the title still centres. With a `status` the
/// middle is as wide as there is room, and says what is going on.
struct ScreenHeader<Leading: View, Trailing: View>: View {
    var title: String?
    /// A plain line under the title that says more about it.
    var detail: String?
    /// What the thread is doing: the line, and a few words under the title.
    var status: HeaderStatus?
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
        .padding(.horizontal, Layout.edge)
        .padding(.top, Layout.edgeVertical)
        .padding(.bottom, Spacing.s)
    }

    @ViewBuilder private var middle: some View {
        if let title, let status {
            Button { status.action?() } label: {
                HStack(spacing: Spacing.s) {
                    StatusMark(state: status.mark, size: .header, helpers: status.helpers, owner: status.owner)
                    VStack(alignment: .leading, spacing: 0) {
                        titleText(title)
                        HeaderWords(status: status)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(.leading, Spacing.s)
                .padding(.trailing, Spacing.l)
                .padding(.vertical, Spacing.xs)
                .frame(minHeight: Layout.tapTarget)
                .navGlass(in: .capsule, interactive: status.action != nil)
            }
            .buttonStyle(.press())
            .allowsHitTesting(status.action != nil)
            .accessibilityElement(children: .combine)
            .accessibilityHint(status.hint)
            .accessibilityAddTraits(.isHeader)
            .accessibilityRemoveTraits(status.action == nil ? .isButton : [])
        } else {
            VStack(spacing: Spacing.xxs) {
                if let title { titleText(title) }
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

    private func titleText(_ title: String) -> some View {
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

/// What a thread is doing, for its header.
struct HeaderStatus {
    var mark: StatusMarkState
    var helpers = 0
    /// The thread it is about.
    var owner: String
    /// The words at a moment. Asked again every second while `ticks`.
    var text: (Date) -> String
    /// The words count down.
    var ticks = false
    /// What a tap opens, for VoiceOver.
    var hint = ""
    var action: (() -> Void)?
}

private struct HeaderWords: View {
    let status: HeaderStatus

    var body: some View {
        ZStack(alignment: .leading) {
            if status.ticks {
                TimelineView(.periodic(from: .now, by: 1)) { context in line(context.date) }
                    .transition(.fittedWords)
            } else {
                line(.now)
                    .id(status.text(.now))
                    .transition(.fittedWords)
            }
        }
        .animation(Motion.refit, value: status.ticks ? nil : status.text(.now))
    }

    private func line(_ now: Date) -> some View {
        Text(status.text(now)).headerStatusType()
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
