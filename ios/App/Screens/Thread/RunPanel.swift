import SwiftUI

struct PanelContent: View {
    let state: ThreadScreenState
    let page: ThreadPage
    let openTask: (_ taskID: String) -> Void
    let close: () -> Void
    let loadOlder: () -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// Where the words begin: under the line.
    private static let top: CGFloat = 156
    /// A choice is seen before the panel closes on it.
    private static let seen: Duration = .milliseconds(140)

    var body: some View {
        let run = ThreadRun(lastOf: state.entries, hasOlder: state.hasOlder)
        let tally = RunTally(run, words: page.reader.words(of:))
        VStack(spacing: 0) {
            VStack(spacing: Spacing.xxs) {
                headline
                detail(run)
                    .type(.rowTitle, weight: .regular)
                    .monospacedDigit()
                    .foregroundStyle(Palette.textSecondary)
            }
            .multilineTextAlignment(.center)
            .padding(.horizontal, Spacing.m)
            .padding(.bottom, Spacing.ml)
            ForEach(WorkSort.allCases, id: \.self) { sort in
                TallyRow(
                    sort: sort, count: tally.counts[sort],
                    none: run.isCut ? "not loaded" : run.end == nil ? "not yet" : "nothing",
                    isOn: page.only?.sort == sort
                ) { choose(sort) }
            }
            LengthPicker(page: page)
                .padding(.top, Spacing.m)
        }
        .padding(.top, Self.top)
        .padding([.horizontal, .bottom], Spacing.m)
        .contentShape(.rect)
        .onTapGesture(perform: close)
        // The counts want the whole run.
        .task(id: run.isCut && state.mayAskForOlder) { if run.isCut, state.mayAskForOlder { loadOlder() } }
    }

    /// What the thread's last row says: the panel stands over it.
    @ViewBuilder private var headline: some View {
        if state.connection == .live, let status = state.status, status.isUnderWay {
            WithLiveWords { live in
                Paced(value: NowRow.Words(.doing(status.with(live), joined: false)), pace: NowRow.Words.pace) { words in
                    let title = title(words.text.isEmpty ? status.kind : words.text)
                    if let task = status.taskID {
                        Button {
                            openTask(task)
                        } label: {
                            title
                        }
                        .buttonStyle(.press(.row))
                        .accessibilityHint("Shows the task's output")
                    } else {
                        title
                    }
                }
            }
        } else {
            title(HeaderCap(state).words ?? state.power.word)
        }
    }

    private func title(_ words: String) -> some View {
        ChangingWords(told: words) {
            Text(words)
                .type(.sheetTitle, weight: .semibold)
                .foregroundStyle(Palette.text)
                .lineLimit(2)
        }
        .animation(Motion.refit, value: words)
        .accessibilityAddTraits(.isHeader)
    }

    /// How long it has been going on, what it cost, or when the machine
    /// pauses. Without any of them, or out of touch, its place stays.
    @ViewBuilder private func detail(_ run: ThreadRun) -> some View {
        if state.connection != .live {
            Text(" ")
        } else if let status = state.status {
            if status.isUnderWay, let since = status.since {
                EverySecond(from: since) { now in
                    let time = Int64(now.timeIntervalSince(since) * 1_000)
                    Text(Formats.elapsed(time).map { "\($0) so far" } ?? " ")
                }
            } else {
                Text(status.isUnderWay ? " " : run.end?.cost ?? " ")
            }
        } else if state.power.counts {
            EverySecond { now in
                Text(state.power.pausesValue(now: now).map { "Pauses \($0.sentenceMiddle)" } ?? " ")
            }
        } else {
            Text(" ")
        }
    }

    private func choose(_ sort: WorkSort) {
        if page.only?.sort == sort {
            page.showAll(still: reduceMotion)
        } else {
            page.keepOnly(sort, still: reduceMotion)
        }
        // The tap is seen first.
        Task {
            try? await Task.sleep(for: Self.seen)
            close()
        }
    }
}

/// "Changed", and at the end of its row what that came to.
private struct TallyRow: View {
    let sort: WorkSort
    let count: RunTally.Count?
    let none: String
    let isOn: Bool
    let action: () -> Void

    private static let height: CGFloat = 46

    var body: some View {
        Button(action: action) {
            HStack(spacing: Spacing.ml) {
                Text(sort.name).type(.body)
                Spacer(minLength: 0)
                HStack(spacing: Spacing.snug) {
                    Text(count?.text ?? none)
                        .foregroundStyle(
                            count == nil
                                ? Palette.textFaint
                                : count?.isTrouble == true ? Tone.failed.color : Palette.textSecondary)
                    if let count, count.added > 0 || count.removed > 0 {
                        LineCounts(added: count.added, removed: count.removed)
                    }
                }
                .type(.rowTitle, weight: .regular)
                .monospacedDigit()
                .lineLimit(1)
            }
            .foregroundStyle(count == nil ? Palette.textFaint : Palette.text)
            .padding(.horizontal, Spacing.ml)
            .frame(minHeight: Self.height)
            .background(isOn ? Palette.fill : .clear, in: .rounded(Radius.sidebarRow))
            .contentShape(.rect)
        }
        .buttonStyle(.press(.row, dimsWhenDisabled: false))
        .disabled(count == nil)
        .accessibilityElement(children: .combine)
        .accessibilityHint(count == nil ? "" : isOn ? "Brings the rest back" : "Keeps only this in focus")
        .accessibilityAddTraits(isOn ? .isSelected : [])
    }
}

/// The three lengths of a thread, and the one it is at: the thumb goes with
/// the thread.
private struct LengthPicker: View {
    let page: ThreadPage
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private static let names = ["Summary", "Story", "Steps"]
    /// The thumb's height, and the groove around it.
    private static let height: CGFloat = 42
    private static let groove: CGFloat = 3

    var body: some View {
        HStack(spacing: 0) {
            ForEach(Self.names.indices, id: \.self) { length in
                let isOn = page.folding.length == length
                Button {
                    page.show(length, still: reduceMotion)
                } label: {
                    Text(Self.names[length])
                        .type(.rowTitle)
                        .foregroundStyle(isOn ? Palette.text : Palette.textSecondary)
                        .lineLimit(1)
                        .minimumScaleFactor(0.7)
                        .frame(maxWidth: .infinity, minHeight: Self.height)
                        .contentShape(.capsule)
                }
                .buttonStyle(.press(.row))
                .accessibilityAddTraits(isOn ? .isSelected : [])
            }
        }
        .background { Thumb(folding: page.folding, count: Self.names.count) }
        .padding(Self.groove)
        .background(Palette.trough, in: .capsule)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("How much to show")
    }

    private struct Thumb: View {
        let folding: Folding
        let count: Int

        var body: some View {
            GeometryReader { space in
                let width = space.size.width / CGFloat(count)
                Capsule().fill(Palette.fillStrong).frame(width: width).offset(x: width * folding.position)
            }
        }
    }
}

extension WorkSort {
    var name: String {
        switch self {
        case .read: "Read"
        case .changed: "Changed"
        case .checked: "Checked"
        case .asked: "Asked"
        case .shipped: "Shipped"
        }
    }

    /// The header's words while only this is in focus.
    var shown: String { "Showing what it \(name.lowercased())" }
}

extension EnvironmentValues {
    /// The only sort of work that is in focus.
    @Entry var onlySort: WorkSort?
}
