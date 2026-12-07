import SwiftUI

/// The floating header every full-screen place shares: a leading control,
/// a centred title with an optional monospaced subtitle, and trailing
/// controls. With no trailing controls the title still centres. A
/// `status` in place of the subtitle makes the title a control; a
/// `titleTone` and a `detail` make the title itself the state (the
/// machine's "Agent is driving").
struct ScreenHeader<Leading: View, Trailing: View>: View {
    var title: String?
    /// The title is a state: a dot in its colour goes before the words.
    var titleTone: Tone?
    var titlePulsing = false
    var subtitle: String?
    /// A state the subtitle reports ("Offline"): a dot in its colour goes
    /// before the words, which stay grey.
    var subtitleTone: Tone?
    /// A plain line under the title that says more about its state and
    /// opens nothing; wins over `subtitle`.
    var detail: String?
    /// A state under the title that opens more about it; wins over both.
    var status: HeaderStatus?
    /// Fades scrolled content out under the header.
    var fades = false
    @ViewBuilder var leading: Leading
    @ViewBuilder var trailing: Trailing

    var body: some View {
        HStack(spacing: Spacing.s) {
            leading
            if let status {
                Button(action: status.action) {
                    titles.frame(minHeight: Layout.tapTarget)
                }
                .buttonStyle(.press())
                .accessibilityHint(status.hint)
            } else {
                titles
            }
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

    private var titles: some View {
        VStack(spacing: Spacing.xxs) {
            if let title {
                HStack(spacing: Spacing.s) {
                    if let titleTone {
                        StatusDot(color: titleTone.color, pulsing: titlePulsing)
                            .animation(Motion.tone, value: titleTone)
                    }
                    Text(title)
                        .type(.rowTitle, weight: .semibold)
                        .foregroundStyle(Palette.text)
                        .lineLimit(1)
                        // A state's words shrink before they are cut short.
                        .minimumScaleFactor(titleTone == nil ? 1 : 0.7)
                }
            }
            if let status {
                HeaderStatusLine(status: status)
            } else if let detail {
                Text(detail).headerStatusType().minimumScaleFactor(0.7)
            } else if let subtitle {
                HStack(spacing: Spacing.xs + Spacing.xxs) {
                    if let subtitleTone {
                        StatusDot(color: subtitleTone.color, size: StatusDot.small)
                    }
                    Text(subtitle)
                        .type(.monoSmall)
                        .foregroundStyle(subtitleTone == nil ? Palette.textTertiary : Palette.textSecondary)
                        .lineLimit(1)
                }
            }
        }
        .frame(maxWidth: .infinity)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(title == nil ? [] : .isHeader)
    }
}

/// A header's subtitle as a control, like a title menu: a state dot, a few
/// words, and a chevron that says a tap opens more.
struct HeaderStatus {
    /// The state's tone: the dot's colour.
    var tone: Tone
    var pulsing = false
    /// The words at a moment. Asked again every second while `ticks`.
    var text: (Date) -> String
    /// The words count down.
    var ticks = false
    /// What a tap opens, for VoiceOver.
    var hint: String
    var action: () -> Void
}

private struct HeaderStatusLine: View {
    let status: HeaderStatus

    var body: some View {
        HStack(spacing: Spacing.xs + Spacing.xxs) {
            StatusDot(color: status.tone.color, size: StatusDot.small, pulsing: status.pulsing)
                .animation(Motion.tone, value: status.tone)
            Group {
                if status.ticks {
                    TimelineView(.periodic(from: .now, by: 1)) { context in line(context.date) }
                } else {
                    line(.now)
                }
            }
            Image(systemName: "chevron.down")
                .icon(.micro)
                .foregroundStyle(Palette.textTertiary)
                .accessibilityHidden(true)
        }
    }

    private func line(_ now: Date) -> some View {
        Text(status.text(now)).headerStatusType()
    }
}

private extension Text {
    /// The words of a header's status line, a control or not.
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
        title: String? = nil, titleTone: Tone? = nil, titlePulsing: Bool = false,
        subtitle: String? = nil, subtitleTone: Tone? = nil, detail: String? = nil,
        fades: Bool = false, @ViewBuilder leading: () -> Leading
    ) {
        self.init(title: title, titleTone: titleTone, titlePulsing: titlePulsing, subtitle: subtitle,
                  subtitleTone: subtitleTone, detail: detail, fades: fades,
                  leading: leading, trailing: { HeaderSpacer() })
    }
}
