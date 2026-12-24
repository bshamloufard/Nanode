import SwiftUI

struct MachineTitle: View {
    let story: MachineStory
    let motion: MachineMotion

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xxs) {
            ZStack(alignment: .leading) {
                Text(story.title)
                    .type(.place)
                    .lineLimit(1)
                    .minimumScaleFactor(0.7)
                    .id(story.title)
                    .transition(.words)
            }
            ZStack(alignment: .leading) {
                detail
                    .type(.rowTitle, weight: .regular)
                    .lineLimit(1)
                    .foregroundStyle(Palette.textSecondary)
                    .id(story.detail)
                    .transition(.words)
            }
        }
        .padding(.horizontal, Layout.machineEdge)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
        .modifier(TitlePlace(motion: motion))
    }

    @ViewBuilder private var detail: some View {
        if let pausesAt = story.pausesAt {
            TimelineView(.periodic(from: .now, by: 1)) { context in
                let left = MachinePowerState.countdown(pausesAt.timeIntervalSince(context.date))
                Text(left.map { "It pauses in \($0)." } ?? "It pauses soon.").monospacedDigit()
            }
        } else {
            Text(story.detail ?? " ")
        }
    }
}

/// The words, and the work behind them, come in from the edge and fade as
/// history's do.
struct WordsPlace: ViewModifier {
    let motion: MachineMotion

    func body(content: Content) -> some View {
        content.offset(x: motion.arrival.offset).opacity(motion.arrival.words)
    }
}

private struct TitlePlace: ViewModifier {
    let motion: MachineMotion

    private static let top: CGFloat = 25

    func body(content: Content) -> some View {
        let place = motion.rows.title
        content
            .soft(1 - place.presence, blur: RowPlace.blur)
            .offset(y: motion.rows.safeTop + Self.top + place.y)
            .accessibilityHidden(place.presence < 0.5)
    }
}

/// What taking control means, in plain words (handoff 8.1), over the rows
/// gone soft.
struct TakeControlWarning: View {
    let motion: MachineMotion

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            Text("The agent still sees this machine")
                .type(.glance)
                .accessibilityAddTraits(.isHeader)
            Group {
                Text("The agent can see the screen and everything you type here.")
                Text("Whatever you sign in to stays in the agent's browser.")
                Text("Taking control doesn't stop the agent. Stop in the thread does.")
            }
            .type(.body)
            .foregroundStyle(Palette.textSecondary)
        }
        .fixedSize(horizontal: false, vertical: true)
        .padding(.horizontal, Layout.machineEdge)
        .modifier(WarningPlace(motion: motion))
        .allowsHitTesting(false)
    }
}

private struct WarningPlace: ViewModifier {
    let motion: MachineMotion

    private static let blur: CGFloat = 12
    /// Clear of the bar with Take control in it.
    private static let bottom: CGFloat = 108

    func body(content: Content) -> some View {
        let place = motion.rows.warning
        content
            .frame(maxWidth: .infinity, alignment: .leading)
            .soft(1 - place.presence, blur: Self.blur)
            .offset(y: place.y)
            .padding(.bottom, Self.bottom)
            .frame(maxHeight: .infinity, alignment: .bottom)
    }
}
