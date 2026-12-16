import SwiftUI

/// The floating header every full-screen place shares: a leading control,
/// a centred title with an optional subtitle, and trailing controls, each
/// on its own piece of glass. With no trailing controls the title still
/// centres. A `status` in place of the subtitle makes the title a control;
/// a `titleTone` and a `detail` make the title itself the state (the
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

    private var middle: some View {
        ZStack {
            if title != nil, overContent {
                // One control whether or not it opens something, so the
                // glass stays where it is when the connection goes.
                Button { status?.action() } label: {
                    titles.headerPill(interactive: status != nil)
                }
                .buttonStyle(.press())
                .allowsHitTesting(status != nil)
                .accessibilityHint(status?.hint ?? "")
                .accessibilityRemoveTraits(status == nil ? .isButton : [])
            } else {
                titles
            }
        }
        // It grows and shrinks around its middle.
        .frame(maxWidth: .infinity)
        .animation(Motion.refit, value: words)
    }

    /// What the glass fits itself to. Words that count down change in
    /// place.
    private var words: [String?] {
        [title, status.map { $0.ticks ? nil : $0.text(.now) } ?? subtitle]
    }

    private var titles: some View {
        VStack(spacing: Spacing.xxs) {
            if let title {
                HStack(spacing: Spacing.s) {
                    if let titleTone {
                        StatusDot(color: titleTone.color, pulsing: titlePulsing)
                            .animation(Motion.tone, value: titleTone)
                    }
                    ZStack {
                        Text(title)
                            .type(.rowTitle, weight: .semibold)
                            .foregroundStyle(Palette.text)
                            .lineLimit(1)
                            // A state's words shrink before they are cut short.
                            .minimumScaleFactor(titleTone == nil ? 1 : 0.7)
                            .id(title)
                            .transition(.fittedWords)
                    }
                }
            }
            if let status {
                HeaderStatusLine(status: status).transition(.fittedWords)
            } else if let detail {
                Text(detail).headerStatusType().minimumScaleFactor(0.7)
            } else if let subtitle {
                HStack(spacing: Spacing.xs + Spacing.xxs) {
                    if let subtitleTone {
                        StatusDot(color: subtitleTone.color, size: StatusDot.small)
                    }
                    Text(subtitle).headerStatusType()
                }
                // As high as a status, so the title stays where it is.
                .frame(minHeight: HeaderStatusLine.markSize)
                .id(subtitle)
                .transition(.fittedWords)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(title == nil ? [] : .isHeader)
    }
}

/// A header's subtitle as a control, like a title menu: a status mark, a
/// few words, and a chevron that says a tap opens more.
struct HeaderStatus {
    var mark: StatusMarkState
    /// Helpers riding on the working blocks.
    var helpers = 0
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

    /// The mark's size, and the slot it sits in: its drawing reaches past
    /// its size (the timer and the signs are taller than the cube).
    static let markSize: CGFloat = 16
    static let markSlot: CGFloat = 20

    var body: some View {
        HStack(spacing: Spacing.xs) {
            StatusMark(state: status.mark, size: Self.markSize, helpers: status.helpers)
                .frame(width: Self.markSlot, height: Self.markSize)
            ZStack {
                if status.ticks {
                    TimelineView(.periodic(from: .now, by: 1)) { context in line(context.date) }
                        .transition(.fittedWords)
                } else {
                    line(.now)
                        .id(status.text(.now))
                        .transition(.fittedWords)
                }
            }
            // Of words that change again before that is over, what has no
            // room would lie over the mark.
            .clipped()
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
        @ViewBuilder leading: () -> Leading
    ) {
        self.init(title: title, titleTone: titleTone, titlePulsing: titlePulsing, subtitle: subtitle,
                  subtitleTone: subtitleTone, detail: detail,
                  leading: leading, trailing: { HeaderSpacer() })
    }
}
