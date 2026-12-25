import SwiftUI

/// Something to choose from, on glass: a title and its rows at the bottom
/// of the page, under the thumb. The room over them is the way out, and so
/// is pulling them down.
struct ChoicePage<Rows: View>: View {
    let title: String
    /// Its rows are searched: they start at the top, so that the field stays
    /// where it is as they get fewer.
    var isSearched = false
    /// Back to what this was opened from; nil where it is the first.
    var back: (() -> Void)?
    @ViewBuilder var rows: Rows

    @Environment(\.leave) private var leave
    @State private var height: CGFloat = 0

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                Button {
                    leave()
                } label: {
                    Color.clear.frame(minHeight: Layout.tapTarget, maxHeight: isSearched ? Layout.tapTarget : .infinity)
                        .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Close")
                heading
                rows
            }
            .frame(minHeight: height, alignment: .top)
            .padding(.bottom, Spacing.m)
        }
        .scrollIndicators(.hidden)
        .scrollBounceBehavior(.basedOnSize)
        .onGeometryChange(for: CGFloat.self, of: \.size.height) { height = $0 - Spacing.m }
    }

    @ViewBuilder
    private var heading: some View {
        let words = Text(title)
            .type(.sheetTitle)
            .foregroundStyle(Palette.text)
            .accessibilityAddTraits(.isHeader)
        Group {
            if let back {
                Button(action: back) {
                    HStack(spacing: Spacing.s) {
                        Image(systemName: "chevron.left").icon(.small)
                        words
                    }
                    .frame(minHeight: Layout.tapTarget)
                    .contentShape(.rect)
                }
                .buttonStyle(.press())
                .accessibilityLabel("Back from \(title)")
            } else {
                words.frame(minHeight: Layout.tapTarget)
            }
        }
        .padding(.horizontal, Layout.edge)
        .padding(.bottom, Spacing.xs)
    }
}

enum ChoiceMotion {
    /// The check going to what is chosen.
    static let check: Animation = .spring(duration: 0.28, bounce: 0)
}

/// One of the things to choose from, as history writes a thread: a line,
/// and what there is to say of it in quieter words. The check is one check,
/// and goes to what is chosen.
struct ChoiceRow<Value: Hashable>: View {
    let name: String
    var detail: String?
    let value: Value
    let chosen: Value
    let checks: Namespace.ID
    let choose: (Value) -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button {
            choose(value)
        } label: {
            ChoiceLabel(name: name, detail: detail) {
                if value == chosen {
                    Glyph("checkmark", size: .small)
                        .matchedGeometryEffect(id: reduceMotion ? AnyHashable(value) : AnyHashable("check"), in: checks)
                        .transition(reduceMotion ? .opacity : .identity)
                }
            }
        }
        .buttonStyle(.press(.row))
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(value == chosen ? [.isButton, .isSelected] : .isButton)
    }
}

/// A row that goes on to more to choose from.
struct ChoiceLink: View {
    let name: String
    var detail: String?
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            ChoiceLabel(name: name, detail: nil) {
                HStack(spacing: Spacing.s) {
                    if let detail { Text(detail).type(.callout, weight: .regular) }
                    Image(systemName: "chevron.right").icon(.micro)
                }
                .foregroundStyle(Palette.textSecondary)
            }
        }
        .buttonStyle(.press(.row))
    }
}

private struct ChoiceLabel<End: View>: View {
    let name: String
    let detail: String?
    @ViewBuilder var end: End

    var body: some View {
        HStack(spacing: Spacing.m) {
            VStack(alignment: .leading, spacing: 0) {
                Text(name)
                    .type(.headline)
                    .foregroundStyle(Palette.text)
                if let detail {
                    Text(detail)
                        .type(.subtitle)
                        .foregroundStyle(Palette.textSecondary)
                }
            }
            .multilineTextAlignment(.leading)
            Spacer(minLength: Spacing.m)
            end
        }
        .padding(.horizontal, Layout.edge)
        .padding(.vertical, Spacing.xs)
        .frame(minHeight: Layout.choiceRow)
        .contentShape(.rect)
    }
}
