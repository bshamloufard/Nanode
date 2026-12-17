import ActivityKit
import SwiftUI
import WidgetKit

@main
struct NanodeWidgets: WidgetBundle {
    var body: some Widget { LiveActivityWidget() }
}

/// The Live Activity in every place iOS puts it. The Lock Screen's card is
/// also StandBy's (doubled) and the Mac's; the small one is the watch's and
/// the car's.
struct LiveActivityWidget: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: LiveAttributes.self) { context in
            LockScreenView(story: LiveStory(context))
        } dynamicIsland: { context in
            let story = LiveStory(context)
            return DynamicIsland {
                DynamicIslandExpandedRegion(.leading) { IslandLeading(story: story) }
                DynamicIslandExpandedRegion(.trailing) { IslandTrailing(story: story) }
                DynamicIslandExpandedRegion(.bottom) { IslandBottom(story: story) }
            } compactLeading: {
                LiveMark(card: story?.first, size: LiveLayout.compactMark)
            } compactTrailing: {
                CompactTrailing(story: story)
            } minimal: {
                LiveMark(card: story?.first, size: LiveLayout.compactMark)
            }
            .contentMargins(.all, 0, for: .expanded)
            .widgetURL(story?.first?.link)
        }
        .supplementalActivityFamilies([.small])
    }
}

extension LiveStory {
    /// What the activity holds now, with what the user has just done to it;
    /// nil when this phone cannot open it.
    init?(_ context: ActivityViewContext<LiveAttributes>) {
        guard let news = LiveSeal.open(context.state.sealed, with: context.attributes.key) else { return nil }
        self.init(news, hand: LiveHand.current, lost: context.isStale)
    }
}

extension LiveCard {
    var link: URL { LiveLink(threadID: id).url }
}

/// The activity's own measures.
nonisolated enum LiveLayout {
    /// iOS cuts what is taller.
    static let card: CGFloat = 160
    static let cardMark: CGFloat = 54
    static let compactMark: CGFloat = 24
    static let smallMark: CGFloat = 34
    /// The least the words of a row have beside its title: "Running the tests".
    static let rowWords: CGFloat = 110
    static let button: CGFloat = 36

    // The open island is 160 points high at most as well, and iOS cuts all
    // in it to a shape 13 points further in with corners of about 40. These
    // keep the mark, the buttons and the last row clear of that.
    static let islandMark: CGFloat = 26
    static let islandTop: CGFloat = 20
    static let islandEdge: CGFloat = 20
    static let islandBottom: CGFloat = 19
    /// As low as the camera. iOS puts some 9 points more under it.
    static let islandBand: CGFloat = 29
    static let islandGap: CGFloat = 9
    /// All that is left under the band, in every state.
    static let islandBody: CGFloat = 160 - islandBand - islandGap
    /// The text sizes the 160 points have room for.
    static let textSizes = ...DynamicTypeSize.xxLarge
}
