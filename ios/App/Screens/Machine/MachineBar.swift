import SwiftUI

/// What the machine is doing, in words under it, as a picture's label is:
/// the mark, a line, and one quieter line.
struct MachineWords: View {
    let story: MachineStory
    /// The same for every state, so the title never moves.
    let height: CGFloat

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            HStack(spacing: Spacing.s + Spacing.xxs) {
                StatusMark(state: story.mark, size: 20)
                    .frame(width: 24, height: 24)
                ZStack(alignment: .leading) {
                    Text(story.title)
                        .type(.sheetTitle)
                        .foregroundStyle(Palette.text)
                        .lineLimit(1)
                        .minimumScaleFactor(0.7)
                        .id(story.title)
                        .transition(.words)
                }
            }
            ZStack(alignment: .leading) {
                detail
                    .lineLimit(1)
                    // A path keeps its file's name, a command its end.
                    .truncationMode(story.detailIsCode ? .middle : .tail)
                    .foregroundStyle(Palette.textSecondary)
                    .id(story.detail)
                    .transition(.words)
            }
        }
        .frame(height: height, alignment: .topLeading)
        .animation(Motion.swapIn, value: story.title)
        .animation(Motion.swapIn, value: story.detail)
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder private var detail: some View {
        if let pausesAt = story.pausesAt {
            TimelineView(.periodic(from: .now, by: 1)) { context in
                let left = MachinePowerState.countdown(pausesAt.timeIntervalSince(context.date))
                Text(left.map { "It pauses in \($0)." } ?? "It pauses soon.")
                    .type(.rowTitle, weight: .regular)
                    .monospacedDigit()
            }
        } else {
            Text(story.detail ?? "")
                .type(story.detailIsCode ? .mono : .rowTitle, weight: .regular)
        }
    }
}

/// The one thing to do next, where the composer is in a thread and shaped
/// like it: the words on the left, and a round light button that does it.
/// The whole bar is the button.
struct MachineBar: View {
    let title: String
    let symbol: String
    var enabled = true
    var busy = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 0) {
                ZStack(alignment: .leading) {
                    Text(title)
                        .type(.headline)
                        .foregroundStyle(enabled ? Palette.text : Palette.textFaint)
                        .lineLimit(1)
                        .id(title)
                        .transition(.words)
                }
                .padding(.leading, Layout.barText)
                Spacer(minLength: Spacing.s)
                ZStack {
                    if busy {
                        Spinner()
                    } else {
                        Glyph(symbol, color: enabled ? Palette.onPrimary : Palette.textFaint)
                            .id(symbol)
                            .transition(.swap)
                    }
                }
                .frame(width: 39, height: 39)
                .background(enabled && !busy ? Palette.text : Palette.fill, in: .circle)
                .frame(width: Layout.tapTarget, height: Layout.tapTarget)
            }
            .padding(Layout.barInset)
            .floatingBar()
            .contentShape(.rounded(Radius.bar))
        }
        .buttonStyle(.press(dimsWhenDisabled: false))
        .disabled(!enabled || busy)
        .animation(Motion.swapIn, value: title)
        .animation(Motion.pressDown, value: enabled)
    }
}

extension MachineStory.Next {
    var title: String {
        switch self {
        case .takeControl, .wait: "Take control"
        case .continueHere: "Continue here"
        case .handBack: "Hand back"
        case .start: "Start the machine"
        case .retry: "Try again"
        }
    }

    var symbol: String {
        switch self {
        case .takeControl, .wait, .continueHere: "cursorarrow"
        case .handBack: "arrow.uturn.backward"
        case .start: "power"
        case .retry: "arrow.clockwise"
        }
    }
}
