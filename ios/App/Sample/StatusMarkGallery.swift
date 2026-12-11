#if DEBUG
import SwiftUI

/// Every status mark, for judging the design and measuring its cost.
/// Debug builds only; launched with `-statusMarks <mode>`:
///
/// - `gallery`: each state in a thread's header, at 22, 20 and 16 points,
///   its still frame large, and film strips of loops and morphs; each
///   Working loop in a header, still, and frame by frame with 0 to 3
///   helpers.
/// - `threads`: eight working threads in the thread list.
/// - `bench`: forty moving marks in a scrolling list, with the clock's
///   figures; the working ones take the four loops in turn. `bench-still` is forty marks that do not move, and
///   `bench-dots` the same list with the pulsing dots it replaces.
/// - `one`: a single header, working (`-statusMarksLoop <loop>` picks the
///   loop; the round by default).
struct StatusMarkGallery: View {
    enum Mode: String {
        case gallery, threads, bench, benchStill = "bench-still", benchDots = "bench-dots", one
    }

    /// The loop `-statusMarksLoop` asks for.
    static var requestedLoop: WorkLoop {
        let args = ProcessInfo.processInfo.arguments
        guard let i = args.firstIndex(of: "-statusMarksLoop"), args.indices.contains(i + 1) else { return .round }
        return WorkLoop(rawValue: args[i + 1]) ?? .round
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
            case .threads: threads
            case .bench: bench(dots: false)
            case .benchStill: bench(dots: false, still: true)
            case .benchDots: bench(dots: true)
            case .one: one
            }
        }
    }

    // MARK: The gallery

    /// What a thread's header says in each state.
    private static let lines: [(StatusMarkState, String, Int)] = [
        (.rest, "Ready", 0),
        (.boot, "Starting…", 0),
        (.think, "Thinking", 0),
        (.work, "Working · 2 helpers", 2),
        (.write, "Working", 0),
        (.wait, "Waiting on 1 task", 0),
        (.ask, "Needs your decision", 0),
        (.done, "Done", 0),
        (.fail, "Failed", 0),
        (.stop, "Stopped", 0),
        (.offline, "Can't reach the machine", 0),
    ]

    private static func header(_ state: StatusMarkState, _ text: String, helpers: Int = 0) -> some View {
        ScreenHeader(
            title: "Fix the checkout test",
            status: HeaderStatus(mark: state, helpers: helpers, text: { _ in text }, hint: "", action: {})
        ) {
            HeaderSpacer()
        } trailing: {
            HeaderSpacer()
        }
    }

    private var gallery: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.xl) {
                    heading("Header").id("headers")
                    ForEach(Self.lines, id: \.0) { state, text, helpers in
                        Self.header(state, text, helpers: helpers)
                    }

                    heading("Working, four ways").id("working")
                    ForEach(WorkLoop.allCases, id: \.self) { loop in
                        Self.header(.work, "Working · \(loop.rawValue)")
                            .environment(\.markOwner, MarkOwner(loop: loop))
                    }
                    ForEach(WorkLoop.allCases, id: \.self) { loop in
                        Self.header(.work, "Working · 3 helpers", helpers: 3)
                            .environment(\.markOwner, MarkOwner(loop: loop))
                    }

                    heading("Working, still").id("working-stills")
                    LazyVGrid(columns: Array(repeating: GridItem(.flexible()), count: 4), spacing: Spacing.l) {
                        ForEach(WorkLoop.allCases, id: \.self) { loop in
                            ForEach(0..<4, id: \.self) { helpers in
                                VStack(spacing: Spacing.s) {
                                    StatusMark(state: .work, size: 34, helpers: helpers, frame: .at(loop.stillTime))
                                        .frame(height: 70)
                                    caption("\(loop.rawValue) +\(helpers)")
                                }
                                .environment(\.markOwner, MarkOwner(loop: loop))
                            }
                        }
                    }

                    heading("Working, frame by frame").id("working-loops")
                    ForEach(WorkLoop.allCases, id: \.self) { loop in
                        ForEach([0, 3], id: \.self) { helpers in
                            strip("\(loop.rawValue) +\(helpers), \(String(format: "%.2f", loop.period)) s", (0..<8).map { (StatusMarkState.work, StatusMark.Frame.at(loop.period * Double($0) / 8)) }, helpers: helpers)
                                .environment(\.markOwner, MarkOwner(loop: loop))
                        }
                    }
                    ForEach(Self.workMorphs.indices, id: \.self) { i in
                        let (from, to, loop) = Self.workMorphs[i]
                        strip("\(from.rawValue) to \(to.rawValue) · \(loop.rawValue)", (0...7).map { (to, StatusMark.Frame.morph(from: from, progress: Double($0) / 7)) })
                            .environment(\.markOwner, MarkOwner(loop: loop))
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
                                StatusMark(state: state, size: 56, helpers: state == .work ? 2 : 0, frame: .at(state.stillTime()))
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

    /// Into and out of each new loop.
    private static let workMorphs: [(StatusMarkState, StatusMarkState, WorkLoop)] = [
        (.think, .work, .tower), (.work, .done, .tower),
        (.think, .work, .press), (.work, .ask, .press),
        (.think, .work, .sort), (.work, .wait, .sort),
    ]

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

    // MARK: Eight working threads

    /// Eight threads as the thread list draws them, every one working.
    /// The ids are random version-4 UUIDs (seeded, not picked), so the
    /// loops fall as the rule would pick them for real threads.
    private static let workingRows: [ThreadRowState] = [
        ("4a1631d5-1a87-4c85-a5a9-e2d37bc27155", "Fix the flaky checkout test", "Running the test suite"),
        ("a03996af-66cd-4dac-ba13-01fd4aa6a5a1", "Split billing out of the monolith", "Editing 4 files"),
        ("a47fa7a8-d234-4103-a049-f9e269442194", "Upgrade to Node 22", "Running a command"),
        ("cf862bc5-9a50-47c8-ae7a-58fa365ddf73", "Add rate limits to the public API", "Running 2 helpers"),
        ("e91a2d49-371d-4cf9-bbb5-ead834bac0f8", "Profile the slow dashboard query", "Working"),
        ("bb7ce3a6-566c-4df7-b6ee-1075bc9041fc", "Write the migration for tags", "Running a command"),
        ("5b00f2e2-7e9a-4c25-a47e-d828f0a3921a", "Port the settings page to SwiftUI", "Reading the bundle report"),
        ("aaf45fb8-a732-4e02-ac8d-38a7249872c7", "Triage last night's crash reports", "Working"),
    ].map { id, title, what in
        ThreadRowState(id: id, title: title, subtitle: "\(what) · now", mark: .work, unread: false, group: .running)
    }

    private var threads: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.l) {
                ForEach(Self.workingRows) { row in
                    ThreadRowLabel(row: row)
                    Text(MarkOwner(id: row.id).loop.rawValue)
                        .type(.caption)
                        .foregroundStyle(Palette.textFaint)
                        .padding(.leading, 20 + Spacing.m)
                        .padding(.top, -Spacing.m)
                }
            }
            .padding(Spacing.l)
        }
    }

    // MARK: The bench

    private static let benchStates: [StatusMarkState] = [.work, .think, .boot, .wait, .write, .ask]
    /// Still marks, and fail, which shakes once and then holds.
    private static let stillStates: [StatusMarkState] = [.rest, .done, .stop, .offline, .fail]

    /// The bench's rows take the loops in turn (its working rows are every
    /// sixth), so every loop is on screen whatever ids would hash to.
    private static func benchOwner(_ i: Int) -> MarkOwner {
        MarkOwner(loop: WorkLoop.allCases[(i / benchStates.count) % WorkLoop.allCases.count],
                  phase: Double(i) / 40)
    }

    private func bench(dots: Bool, still: Bool = false) -> some View {
        VStack(spacing: 0) {
            BenchFigures(dots: dots)
            List(0..<40, id: \.self) { i in
                HStack(spacing: Spacing.m) {
                    let states = still ? Self.stillStates : Self.benchStates
                    let state = states[i % states.count]
                    let owner = Self.benchOwner(i)
                    if dots {
                        StatusDot(color: Tone.agent.color, pulsing: true)
                            .frame(width: 22)
                    } else {
                        StatusMark(state: state, size: 16, helpers: i % 4)
                            .frame(width: 22)
                            .environment(\.markOwner, owner)
                    }
                    Text("Thread \(i + 1) · \(state == .work ? owner.loop.rawValue : state.rawValue)")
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
            Self.header(.work, "Working")
                .padding(Spacing.l)
                .environment(\.markOwner, MarkOwner(loop: Self.requestedLoop))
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
