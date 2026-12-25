import NanodeProto
import SwiftUI

// The settings pages' parts: groups of rows, which are words on glass. The
// inline editors for durations and money are in SettingsEditors.

/// The settings pages' own measures.
enum SettingsLayout {
    /// A provider's mark over its page, and the column it has in a row.
    static let mark: CGFloat = 26
    static let markColumn: CGFloat = 22
    /// How tall a place stands while it has nothing to show: a line, a
    /// page of rows, the month's spend.
    static let waitingRow: CGFloat = 80
    static let waitingPage: CGFloat = 120
    static let waitingUsage: CGFloat = 160
}

/// What a page of settings is about, over its rows.
struct SettingsHeading: View {
    let title: String
    let detail: String
    /// The detail needs the user: it takes the tone's mark.
    var flag: Tone?
    /// A model provider's own mark.
    var provider: ModelProvider?
    var busy = false

    var body: some View {
        HStack(spacing: Spacing.m) {
            if let provider { ProviderMark(provider: provider, size: SettingsLayout.mark) }
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(title)
                    .type(.headline, weight: .semibold)
                    .foregroundStyle(Palette.text)
                Text(detail)
                    .type(.subtitle)
                    .foregroundStyle(Palette.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .flagged(flag)
            }
            Spacer(minLength: 0)
            if busy { Spinner() }
        }
        .accessibilityElement(children: .combine)
    }
}

/// Rows that belong together, under a name of their own, and what there is
/// to say of them.
struct SettingsSection<Content: View>: View {
    var title: String?
    var footer: String?
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            if let title { SectionLabel(title) }
            VStack(spacing: 0) { content }
            if let footer { Text(footer).smallPrint() }
        }
    }
}

/// A row's name, on the left.
struct RowLabel: View {
    let text: String
    var color: Color = Palette.text

    init(_ text: String, color: Color = Palette.text) {
        self.text = text
        self.color = color
    }

    var body: some View {
        Text(text)
            .type(.headline)
            .foregroundStyle(color)
    }
}

/// A label and a value on one line.
struct SettingsValueRow: View {
    let label: String
    let value: String
    var mono = false

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            RowLabel(label, color: Palette.textSecondary)
            Spacer(minLength: Spacing.l)
            Text(value)
                .type(mono ? .mono : .headline, weight: .regular)
                .foregroundStyle(Palette.text)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .listRow()
        .accessibilityElement(children: .combine)
    }
}

/// A row that opens a page of settings, or something else over this one.
struct SettingsLinkRow: View {
    let label: String
    var detail: String?
    /// The detail needs the user: it takes the tone's mark.
    var flag: Tone?
    /// A model provider's row leads with the provider's own mark.
    var provider: ModelProvider?
    /// It leads to something that cannot be undone: its name is in the
    /// failed colour, as the platform writes a destructive action.
    var destructive = false
    /// What it says is on its way to the server.
    var isSaving = false
    let opens: Opens
    @Environment(\.settingsPath) private var path

    enum Opens {
        case page(SettingsPage)
        /// Something over this page.
        case other(() -> Void)
    }

    var body: some View {
        Button {
            switch opens {
            case .page(let page): path.wrappedValue.append(page)
            case .other(let open): open()
            }
        } label: {
            HStack(spacing: Spacing.m) {
                if let provider {
                    ProviderMark(provider: provider).frame(width: SettingsLayout.markColumn)
                }
                RowLabel(label, color: destructive ? Tone.failed.color : Palette.text)
                Spacer(minLength: Spacing.m)
                if isSaving { Spinner(.mini) }
                if let detail {
                    Text(detail)
                        .type(.rowTitle, weight: .regular)
                        .foregroundStyle(flag == nil ? Palette.textTertiary : Palette.textSecondary)
                        .lineLimit(1)
                        .flagged(flag)
                }
                TrailingChevron()
            }
            .listRow()
        }
        .buttonStyle(.press(.row))
    }
}

/// A row that acts on a tap: its name, and a spinner while it works.
struct SettingsButtonRow: View {
    let label: String
    /// It removes or ends something: its name is in the failed colour.
    var destructive = false
    /// It opens a page outside the app: an arrow at the end says so.
    var external = false
    var busy = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: Spacing.m) {
                RowLabel(label, color: destructive ? Tone.failed.color : Palette.text)
                Spacer(minLength: Spacing.m)
                if busy {
                    Spinner(.mini)
                } else if external {
                    Glyph("arrow.up.right", size: .micro, color: Palette.textFaint)
                }
            }
            .listRow()
            .contentShape(.rect)
        }
        .buttonStyle(.press(.row))
        .disabled(busy)
    }
}

/// A switch.
struct SettingsToggleRow: View {
    let label: String
    var detail: String?
    let isOn: Bool
    var enabled = true
    let set: @MainActor (Bool) -> Void

    var body: some View {
        Toggle(isOn: Binding(get: { isOn }, set: set)) {
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                RowLabel(label)
                if let detail {
                    Text(detail)
                        .type(.caption)
                        .foregroundStyle(Palette.textTertiary)
                }
            }
        }
        // On is the done colour, as the platform's switch is green.
        .tint(Tone.done.color)
        .disabled(!enabled)
        .listRow()
    }
}

/// The message under a setting: its range, or why it was not saved.
struct SettingsMessage: View {
    let text: String
    var isError = true

    var body: some View {
        Text(text)
            .smallPrint(flag: isError ? .failed : nil)
            .padding(.bottom, Spacing.m)
            .accessibilityLabel(isError ? "Error: \(text)" : text)
    }
}

/// How a sign-in on the web stands: what went wrong, or what to do next.
struct SignInMessage: View {
    let text: String
    let isError: Bool

    var body: some View {
        Text(text)
            .smallPrint(Palette.textSecondary, flag: isError ? .failed : nil)
            .accessibilityLabel(isError ? "Error: \(text)" : text)
    }
}
