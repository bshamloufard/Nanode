#if DEBUG
import SwiftUI

/// Every status in a header and in a row, for judging the line beside its
/// design. Debug builds only: `-statusMarks` shows all of them at once,
/// `-statusMarks turns` one header going from status to status.
struct StatusMarkGallery: View {
    /// What the launch arguments ask for, if anything.
    static var requested: String? {
        let args = ProcessInfo.processInfo.arguments
        guard let i = args.firstIndex(of: "-statusMarks") else { return nil }
        return args.indices.contains(i + 1) ? args[i + 1] : ""
    }

    let mode: String

    var body: some View {
        ZStack {
            Palette.background.ignoresSafeArea()
            if mode == "turns" { turns } else { all }
        }
    }

    private var all: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: Spacing.l) {
                ForEach(StatusMarkState.allCases, id: \.self) { state in
                    HStack(spacing: Spacing.xl) {
                        StatusMark(state: state, size: .header, helpers: 2)
                        StatusMark(state: state, helpers: 1)
                        StatusMarkStill(state: state, drawing: state.act.drawing(state.act.still), size: .header)
                        Text(state.rawValue).type(.label).foregroundStyle(Palette.textSecondary)
                    }
                }
            }
            .padding(Spacing.xl)
        }
    }

    private var turns: some View {
        TimelineView(.periodic(from: .now, by: 3)) { context in
            let run: [StatusMarkState] = [.sleep, .boot, .think, .read, .write, .test, .ask, .ship, .done, .rest, .work, .fail]
            let state = run[Int(context.date.timeIntervalSinceReferenceDate / 3) % run.count]
            ScreenHeader(
                title: "Dark mode for receipts",
                status: HeaderStatus(mark: state, owner: "", text: { _ in state.rawValue })
            ) {
                HeaderSpacer()
            } trailing: {
                HeaderSpacer()
            }
        }
    }
}
#endif
