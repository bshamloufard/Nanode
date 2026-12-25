import SwiftUI

extension View {
    /// A pull at the top of this page asks for its news. The pull is on a
    /// string: let go, it rings, and it hums until the news is in.
    func pulledForNews(isLoading: Bool, load: @escaping () -> Void) -> some View {
        modifier(PulledForNews(isLoading: isLoading, load: load))
    }
}

private struct PulledForNews: ViewModifier {
    let isLoading: Bool
    let load: () -> Void

    @State private var pull: CGFloat = 0
    /// The news is asked for as soon as it is pulled far enough, with the
    /// finger still on the string.
    @State private var isAsked = false
    /// How far it was pulled when it was let go, and when that was.
    @State private var freed: (pull: CGFloat, at: Date)?

    /// The system's own sign of a pull is not drawn: the string is this one's.
    private static let hidesSpinner: Void = { UIRefreshControl.appearance().tintColor = .clear }()

    init(isLoading: Bool, load: @escaping () -> Void) {
        (self.isLoading, self.load) = (isLoading, load)
        Self.hidesSpinner
    }

    func body(content: Content) -> some View {
        content
            .refreshable {
                isAsked = pull > 0
                load()
            }
            .onScrollPhaseChange { _, phase in
                guard isAsked, phase != .interacting else { return }
                (isAsked, freed) = (false, (pull, .now))
            }
            .onScrollGeometryChange(for: CGFloat.self) {
                max(0, -$0.contentOffset.y - $0.contentInsets.top)
            } action: {
                pull = $1
            }
            .overlay(alignment: .top) {
                if pull > 0 || freed != nil {
                    NewsString(pull: pull, freed: freed).transition(.opacity)
                }
            }
            .task(id: Wait(since: freed?.at, isLoading: isLoading)) {
                guard freed != nil, !isLoading else { return }
                // Even news that was there at once is heard.
                try? await Task.sleep(for: .seconds(0.9))
                if !Task.isCancelled { withAnimation(Motion.leave) { freed = nil } }
            }
    }

    private struct Wait: Equatable {
        let since: Date?
        let isLoading: Bool
    }
}

private struct NewsString: View {
    let pull: CGFloat
    let freed: (pull: CGFloat, at: Date)?
    /// The room it has to swing up in.
    private static let middle: CGFloat = 110
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        TimelineView(.animation(paused: freed == nil || reduceMotion)) { time in
            let since = freed.map { time.date.timeIntervalSince($0.at) } ?? 0
            Canvas { canvas, size in
                canvas.stroke(string(in: size, since: since), with: .color(Tone.agent.color), lineWidth: 1.5)
            }
        }
        .opacity(freed == nil ? min(1, pull / 60) : 1)
        .frame(height: Self.middle + 170)
        .offset(y: Spacing.l - Self.middle)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    private func string(in size: CGSize, since: Double) -> Path {
        let dip =
            reduceMotion ? 0 : freed.map { min($0.pull, 110) * exp(-2.6 * since) * cos(45.8 * since) } ?? min(pull, 110)
        let hum = freed != nil && !reduceMotion ? 7 * min(1, since * 3) * sin(26 * since) : 0
        return Path { path in
            for step in 0...60 {
                let along = Double(step) / 60, slope = 1 - abs(2 * along - 1)
                let y = Self.middle + dip * (0.72 * slope + 0.28 * sin(.pi * slope / 2)) + hum * sin(3 * .pi * along)
                let point = CGPoint(x: size.width * along, y: y)
                if step == 0 { path.move(to: point) } else { path.addLine(to: point) }
            }
        }
    }
}
