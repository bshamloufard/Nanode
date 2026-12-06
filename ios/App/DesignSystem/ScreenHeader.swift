import SwiftUI

/// The floating header every full-screen place shares: a leading control,
/// a centred title with an optional monospaced subtitle, and trailing
/// controls. With no trailing controls the title still centres.
struct ScreenHeader<Leading: View, Trailing: View>: View {
    var title: String?
    var subtitle: String?
    var subtitleColor: Color = Palette.textTertiary
    /// Fades scrolled content out under the header.
    var fades = false
    @ViewBuilder var leading: Leading
    @ViewBuilder var trailing: Trailing

    var body: some View {
        HStack(spacing: Spacing.s) {
            leading
            VStack(spacing: Spacing.xxs) {
                if let title {
                    Text(title)
                        .type(.rowTitle, weight: .semibold)
                        .foregroundStyle(Palette.text)
                        .lineLimit(1)
                }
                if let subtitle {
                    Text(subtitle)
                        .type(.monoSmall)
                        .foregroundStyle(subtitleColor)
                        .lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(title == nil ? [] : .isHeader)
            trailing
        }
        .padding(.horizontal, Layout.edge)
        .padding(.top, Layout.edgeVertical)
        .padding(.bottom, Spacing.s)
        .background(alignment: .bottom) {
            // Opaque behind the title, so text scrolling under it cannot
            // be read through it.
            if fades { EdgeFade(height: 190, solid: 0.7).offset(y: 44) }
        }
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
        title: String? = nil, subtitle: String? = nil, subtitleColor: Color = Palette.textTertiary,
        fades: Bool = false, @ViewBuilder leading: () -> Leading
    ) {
        self.init(title: title, subtitle: subtitle, subtitleColor: subtitleColor, fades: fades,
                  leading: leading, trailing: { HeaderSpacer() })
    }
}
