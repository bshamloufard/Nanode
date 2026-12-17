import SwiftUI
import WidgetKit

// The forms of the activity. Each is a place for the same pieces.

/// The Lock Screen, StandBy, a Mac's menu bar; and the small one for a
/// watch and a car.
struct LockScreenView: View {
    var story: LiveStory?
    @Environment(\.activityFamily) private var family
    @Environment(\.isLuminanceReduced) private var isDimmed
    @Environment(\.isActivityFullscreen) private var isFullscreen

    var body: some View {
        Group {
            switch family {
            case .small: SmallCard(card: story?.first)
            default: card
            }
        }
        .dynamicTypeSize(LiveLayout.textSizes)
        .opacity(isDimmed ? LiveDim.ink : 1)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        // iOS makes glass of the tint alone, and the wallpaper's colours
        // would come through.
        .background(ground)
        .activityBackgroundTint(ground)
        .activitySystemActionForegroundColor(Palette.text)
        .widgetURL(story?.first?.link)
    }

    private var ground: Color {
        if isDimmed || isFullscreen { return .black }
        return family == .small ? Palette.card : Palette.background
    }

    private var card: some View {
        Group {
            if let card = story?.card {
                OneThread(card: card)
            } else if let story {
                ThreadList(rows: story.rows, rowHeight: 46).padding(.horizontal, 18)
            } else {
                LockedCard()
            }
        }
        .swaps(by: story.scene)
        // The same for all, as iOS would grow its own ground under ours.
        .frame(height: LiveLayout.card)
    }
}

enum LiveDim {
    /// The Always-On display: there, and no more.
    static let ink: Double = 0.62
}

/// One thread on the Lock Screen.
private struct OneThread: View {
    var card: LiveCard
    @Environment(\.isLuminanceReduced) private var isDimmed

    var body: some View {
        VStack(spacing: 0) {
            TitleLine(card: card)
            Spacer(minLength: Spacing.xs)
            HStack(spacing: Spacing.l) {
                LiveMark(card: card, size: LiveLayout.cardMark)
                LiveWords(card: card)
            }
            .frame(minHeight: LiveLayout.cardMark)
            Spacer(minLength: Spacing.s)
            // Their place stays, so that nothing moves as the display dims.
            LiveButtons(card: card)
                .frame(height: LiveLayout.button)
                .opacity(isDimmed ? 0 : 1)
        }
        .padding(14)
    }
}

/// The title keeps its width whatever stands beside it: cut elsewhere, it
/// would blur out and in with each change there.
private struct TitleLine: View {
    var card: LiveCard
    var showsClock = true

    var body: some View {
        HStack(spacing: Spacing.m) {
            Text(card.title)
                .type(.callout, weight: .regular)
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
            if showsClock {
                // As wide as the most it usually says.
                Text("2 others working")
                    .fixedSize()
                    .hidden()
                    .overlay(alignment: .trailing) { LiveClock(card: card).minimumScaleFactor(0.8) }
                    .type(.callout)
            }
        }
        .foregroundStyle(Palette.textSecondary)
        .padding(.horizontal, Spacing.xs)
    }
}

/// Several threads: each with its mark and what it is at. The title takes
/// what it needs, and the words have the rest, so that it stays as it is
/// when they change.
private struct ThreadList: View {
    var rows: [LiveCard]
    var rowHeight: CGFloat

    var body: some View {
        VStack(spacing: 0) {
            ForEach(rows) { row in
                Link(destination: row.link) {
                    HStack(spacing: Spacing.s) {
                        LiveMark(card: row, size: LiveLayout.compactMark)
                        Text(row.title)
                            .type(.button)
                            .foregroundStyle(Palette.text)
                            .layoutPriority(1)
                        Text(row.big)
                            .type(.callout, weight: .regular)
                            .foregroundStyle(Palette.textSecondary)
                            .minimumScaleFactor(0.9)
                            .rolls(by: row.big)
                            .frame(minWidth: LiveLayout.rowWords, maxWidth: .infinity, alignment: .trailing)
                    }
                    .lineLimit(1)
                    .frame(height: rowHeight)
                }
                .transition(.opacity)
            }
        }
    }
}

/// What this phone cannot open: it has not been unlocked since it started,
/// or another install's key sealed it.
private struct LockedCard: View {
    var body: some View {
        HStack(spacing: Spacing.l) {
            LiveMark(card: nil, size: LiveLayout.cardMark)
            Text("Open Nanode to see your agents").type(.glance).foregroundStyle(Palette.text)
            Spacer(minLength: 0)
        }
        .padding(18)
    }
}

/// A watch's Smart Stack and a car's screen: words only, as there is
/// nothing to press that the phone does not have nearer.
private struct SmallCard: View {
    var card: LiveCard?

    var body: some View {
        HStack(spacing: Spacing.m) {
            LiveMark(card: card, size: LiveLayout.smallMark)
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(card?.mark == .ask ? "Needs you" : card?.title ?? "Nanode")
                    .type(.subtitle)
                    .foregroundStyle(Palette.textSecondary)
                    .lineLimit(1)
                Text(card?.big ?? "Open Nanode")
                    .type(.body, weight: .semibold)
                    .foregroundStyle(Palette.text)
                    .lineLimit(2)
                    .minimumScaleFactor(0.85)
                    .rolls(by: card?.big ?? "")
            }
            Spacer(minLength: 0)
        }
        .padding(Spacing.m)
    }
}

// MARK: - The Dynamic Island

// Each part is there in every state, if only as empty room: once one comes
// or goes, iOS fades the whole island into the next. And each keeps its
// size: iOS cuts what leaves to the next one's size at once.

struct IslandLeading: View {
    var story: LiveStory?

    var body: some View {
        ZStack {
            Color.clear
            Group {
                if story.isShared { Color.clear } else { LiveMark(card: story?.card, size: LiveLayout.islandMark) }
            }
            .swaps(by: story.isShared ? "empty" : "mark")
        }
        .frame(width: LiveLayout.islandMark, height: LiveLayout.islandMark)
        .padding(.leading, LiveLayout.islandEdge + Spacing.xs)
        .besideTheCamera()
    }
}

struct IslandTrailing: View {
    var story: LiveStory?

    var body: some View {
        ZStack(alignment: .trailing) {
            Color.clear
            Group {
                if let card = story?.card, !story.isShared { LiveClock(card: card) } else { Color.clear }
            }
            .swaps(by: story?.card == nil || story.isShared ? "empty" : "clock")
        }
        .type(.callout)
        .foregroundStyle(Palette.textSecondary)
        .minimumScaleFactor(0.8)
        .frame(height: LiveLayout.islandMark)
        .padding(.trailing, LiveLayout.islandEdge + Spacing.xs)
        .besideTheCamera()
        .dynamicTypeSize(...DynamicTypeSize.large)
    }
}

private extension View {
    /// The band on the camera's two sides. The mark and the clock hang out
    /// of it, and what is under them leaves them the room.
    func besideTheCamera() -> some View {
        padding(.top, LiveLayout.islandTop).frame(height: LiveLayout.islandBand, alignment: .top)
    }
}

struct IslandBottom: View {
    var story: LiveStory?

    var body: some View {
        Group {
            if let card = story?.card?.within(lines: 2) {
                VStack(spacing: Spacing.s) {
                    Group {
                        if story.isShared { OneOfSeveral(card: card) } else { OneAlone(card: card) }
                    }
                    .frame(maxHeight: .infinity)
                    LiveButtons(card: card).frame(height: LiveLayout.button)
                }
            } else if let story {
                ThreadList(rows: story.rows, rowHeight: story.rows.count > 2 ? 34 : 44).padding(.horizontal, Spacing.xxs)
            } else {
                Text("Open Nanode to see your agents").type(.glance).foregroundStyle(Palette.text)
            }
        }
        // A thread stands elsewhere here once there are others.
        .swaps(by: (story.isShared ? "shared " : "alone ") + story.scene)
        .padding(.horizontal, LiveLayout.islandEdge)
        .padding(.bottom, LiveLayout.islandBottom)
        .frame(height: LiveLayout.islandBody)
        .dynamicTypeSize(LiveLayout.textSizes)
    }
}

/// The only thread, whose mark and time are beside the camera.
private struct OneAlone: View {
    var card: LiveCard

    var body: some View {
        // What is asked goes before where it is asked.
        let isNamed = card.lines == 1
        VStack(alignment: .leading, spacing: Spacing.xxs) {
            if isNamed { TitleLine(card: card, showsClock: false) }
            LiveWords(card: card, room: 2, showsSmall: false).padding(.horizontal, Spacing.xs)
        }
        // Or the name would stay behind in the words that take its place.
        .swaps(by: isNamed ? "named" : "full")
        .padding(.top, LiveLayout.islandTop + LiveLayout.islandMark - LiveLayout.islandBand - LiveLayout.islandGap)
    }
}

/// The thread that needs the user while others run, as on the Lock Screen:
/// its name has to be there, and there is no room for one by the camera.
private struct OneOfSeveral: View {
    var card: LiveCard

    var body: some View {
        HStack(spacing: Spacing.m) {
            LiveMark(card: card, size: LiveLayout.islandMark)
            VStack(alignment: .leading, spacing: 0) {
                Text(card.title)
                    .type(.callout, weight: .regular)
                    .foregroundStyle(Palette.textSecondary)
                    .lineLimit(1)
                LiveWords(card: card, room: 2, showsSmall: false)
            }
        }
        .padding(.horizontal, Spacing.xxs)
    }
}

/// The short half of the island: the time, or what is wanted.
struct CompactTrailing: View {
    var story: LiveStory?

    /// What is said in words; nil while it is the time.
    private var word: String? {
        guard let story else { return "" }
        guard let card = story.card else { return "\(story.count)" }
        return card.word ?? (card.clock.isTime ? nil : "")
    }

    var body: some View {
        // One width in every state: the island would cut a word that leaves
        // to the width of the next. With more, the phone's own signs beside
        // it have to go.
        Text("Decide")
            .fixedSize()
            .hidden()
            .overlay(alignment: .trailing) {
                ZStack(alignment: .trailing) {
                    Group {
                        if let word { Text(word) } else if let card = story?.card { LiveClock(card: card) }
                    }
                    .swaps(by: word ?? "time")
                }
                .lineLimit(1)
                .minimumScaleFactor(0.7)
            }
        .type(.callout, weight: .semibold)
        .foregroundStyle(Palette.text)
        .dynamicTypeSize(...DynamicTypeSize.large)
    }
}

private extension LiveStory? {
    /// Whether there are several threads. Each then has its mark beside its
    /// words, and the island's corners are empty.
    var isShared: Bool { (self?.count ?? 0) > 1 }

    /// What the activity is taken up by: one thread, a list, or nothing this
    /// phone can open. A row more makes another list, as all the others move
    /// for it.
    var scene: String {
        guard let self else { return "locked" }
        return self.card?.id ?? "\(self.rows.count) rows"
    }
}
