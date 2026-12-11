#if DEBUG
import SwiftUI

/// Every status mark, for judging the design and measuring its cost.
/// Debug builds only; launched with `-statusMarks <mode>`:
///
/// - `gallery`: each state in the status pill, at 22, 20 and 16 points,
///   its still frame large, and film strips of loops and morphs.
/// - `bench`: forty moving marks in a scrolling list, with the clock's
///   figures. `bench-still` is forty marks that do not move, and
///   `bench-dots` the same list with the pulsing dots it replaces.
/// - `one`: a single pill, working.
struct StatusMarkGallery: View {
    enum Mode: String {
        case gallery, bench, benchStill = "bench-still", benchDots = "bench-dots", one
    }

    /// The mode the launch arguments ask for, if any.
    static var requested: Mode? {
        let args = ProcessInfo.processInfo.arguments
        guard let i = args.firstIndex(of: "-statusMarks"), args.indices.contains(i + 1) else { return nil }
        return Mode(rawValue: args[i + 1]) ?? .gallery
    }

    let mode: Mode

    var body: some View {
        ZStack {
            Palette.backdrop.ignoresSafeArea()
            switch mode {
            case .gallery: gallery
            case .bench: bench(dots: false)
            case .benchStill: bench(dots: false, still: true)
            case .benchDots: bench(dots: true)
            case .one: one
            }
        }
    }

    // MARK: The gallery

    /// What the pill says in each state, as the prototype's pills did.
    private static let pills: [(StatusMarkState, Tone, String, Int, StatusAction?)] = [
        (.rest, .idle, "Ready", 0, nil),
        (.boot, .agent, "Starting…", 0, nil),
        (.think, .agent, "Thinking", 0, .stop),
        (.work, .agent, "Working · 2 helpers", 2, .stop),
        (.write, .agent, "Working", 0, .stop),
        (.wait, .agent, "Waiting on 1 task", 0, .stopWaiting),
        (.ask, .user, "Needs your decision", 0, .review),
        (.done, .done, "Done", 0, nil),
        (.fail, .failed, "Failed", 0, nil),
        (.stop, .idle, "Stopped", 0, nil),
        (.offline, .idle, "Can't reach the machine", 0, nil),
    ]

    private var gallery: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.xl) {
                    heading("Status pill").id("pills")
                    ForEach(Self.pills, id: \.0) { state, tone, text, helpers, action in
                        StatusPill(status: StatusPillState(tone: tone, mark: state, helpers: helpers, text: text, since: nil, action: action), action: { _ in })
                    }

                    heading("22, 20 and 16 points").id("sizes")
                    LazyVGrid(columns: Array(repeating: GridItem(.flexible()), count: 3), spacing: Spacing.l) {
                        ForEach(StatusMarkState.allCases, id: \.self) { state in
                            VStack(spacing: Spacing.s) {
                                HStack(spacing: Spacing.l) {
                                    StatusMark(state: state, size: 22, helpers: state == .work ? 2 : 0)
                                    StatusMark(state: state, size: 20, helpers: state == .work ? 2 : 0)
                                    StatusMark(state: state, size: 16, helpers: state == .work ? 2 : 0)
                                }
                                .frame(height: 44)
                                caption(state.rawValue)
                            }
                        }
                    }

                    heading("Still frames").id("stills")
                    LazyVGrid(columns: Array(repeating: GridItem(.flexible()), count: 3), spacing: Spacing.l) {
                        ForEach(StatusMarkState.allCases, id: \.self) { state in
                            VStack(spacing: Spacing.s) {
                                StatusMark(state: state, size: 56, helpers: state == .work ? 2 : 0, frame: .at(state.stillTime))
                                    .frame(height: 110)
                                caption(state.rawValue)
                            }
                        }
                    }

                    heading("Loops, frame by frame").id("loops")
                    strip("boot", (0..<8).map { (StatusMarkState.boot, StatusMark.Frame.at(Double($0) * 0.3)) })
                    strip("think", (0..<8).map { (StatusMarkState.think, StatusMark.Frame.at(0.85 + Double($0) * 0.34)) })
                    strip("wait", (0..<8).map { (StatusMarkState.wait, StatusMark.Frame.at(Double($0) * 0.45)) })
                    strip("work", (0..<8).map { (StatusMarkState.work, StatusMark.Frame.at(Double($0) * 0.105)) }, helpers: 2)

                    heading("Morphs, frame by frame").id("morphs")
                    ForEach(Self.morphs.indices, id: \.self) { i in
                        let (from, to) = Self.morphs[i]
                        strip("\(from.rawValue) to \(to.rawValue)", (0...7).map { (to, StatusMark.Frame.morph(from: from, progress: Double($0) / 7)) })
                    }
                }
                .padding(Spacing.l)
            }
            .onAppear {
                let args = ProcessInfo.processInfo.arguments
                if let i = args.firstIndex(of: "-statusMarksAt"), args.indices.contains(i + 1) {
                    proxy.scrollTo(args[i + 1], anchor: .top)
                }
            }
        }
    }

    private static let morphs: [(StatusMarkState, StatusMarkState)] = [
        (.work, .done), (.work, .ask), (.work, .fail), (.boot, .think), (.think, .work), (.work, .wait), (.wait, .fail),
    ]

    private func strip(_ title: String, _ frames: [(StatusMarkState, StatusMark.Frame)], helpers: Int = 0) -> some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            caption(title)
            HStack(spacing: 0) {
                ForEach(frames.indices, id: \.self) { i in
                    StatusMark(state: frames[i].0, size: 22, helpers: helpers, frame: frames[i].1)
                        .frame(maxWidth: .infinity)
                        .frame(height: 46)
                }
            }
            .background(Palette.card, in: .rect(cornerRadius: 12))
        }
    }

    private func heading(_ text: String) -> some View {
        Text(text).type(.rowTitle).foregroundStyle(Palette.text).padding(.top, Spacing.m)
    }

    private func caption(_ text: String) -> some View {
        Text(text).type(.caption).foregroundStyle(Palette.textTertiary)
    }

    // MARK: The bench

    private static let benchStates: [StatusMarkState] = [.work, .think, .boot, .wait, .write, .ask]
    /// Still marks, and fail, which shakes once and then holds.
    private static let stillStates: [StatusMarkState] = [.rest, .done, .stop, .offline, .fail]

    private func bench(dots: Bool, still: Bool = false) -> some View {
        VStack(spacing: 0) {
            BenchFigures(dots: dots)
            List(0..<40, id: \.self) { i in
                HStack(spacing: Spacing.m) {
                    let states = still ? Self.stillStates : Self.benchStates
                    let state = states[i % states.count]
                    if dots {
                        StatusDot(color: Tone.agent.color, pulsing: true)
                            .frame(width: 22)
                    } else {
                        StatusMark(state: state, size: 16, helpers: i % 4)
                            .frame(width: 22)
                    }
                    Text("Thread \(i + 1) · \(state.rawValue)")
                        .type(.body)
                        .foregroundStyle(Palette.textStrong)
                }
                .listRowBackground(Palette.background)
            }
            .scrollContentBackground(.hidden)
        }
    }

    private var one: some View {
        VStack {
            Spacer()
            BenchFigures(dots: false)
            StatusPill(status: StatusPillState(tone: .agent, mark: .work, text: "Working", since: .now, action: .stop), action: { _ in })
                .padding(Spacing.l)
        }
    }

    /// The clock's figures, once a second: frames drawn and the main
    /// thread's time per tick.
    private struct BenchFigures: View {
        let dots: Bool
        @State private var text = "…"

        var body: some View {
            Text(text)
                .type(.monoSmall)
                .foregroundStyle(Palette.textSecondary)
                .padding(Spacing.s)
                .task {
                    while !Task.isCancelled {
                        StatusMarkClock.shared.resetStats()
                        try? await Task.sleep(for: .seconds(2))
                        let s = StatusMarkClock.shared.stats
                        let perTick = s.ticks > 0 ? s.seconds / Double(s.ticks) * 1000 : 0
                        text = dots ? "pulsing dots (no clock)"
                            : String(format: "%.0f ticks/s · %.1f marks/tick · %.3f ms/tick", Double(s.ticks) / 2, s.ticks > 0 ? Double(s.drawn) / Double(s.ticks) : 0, perTick)
                    }
                }
        }
    }
}
#endif
