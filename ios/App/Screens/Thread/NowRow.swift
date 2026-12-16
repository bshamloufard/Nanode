import SwiftUI

/// What the turn is doing this moment, and once it is over how it ended:
/// the one row that stays from the turn's start to its end. Its mark never
/// leaves, so thinking turns into working and working into a check.
///
/// On the left what is being done, in the words a step uses ("Running the
/// tests"), on the right how long the turn has run. Under them the last
/// thing the work itself said: the thought it is in, the line the command
/// just printed. A tap opens that work while it is still going on.
struct NowRow: View {
    let state: NowState
    let openPart: (_ partID: String) -> Void
    let openTask: (_ taskID: String) -> Void

    var body: some View {
        Button(action: open) {
            Paced(value: Words(state), pace: Words.pace) { words in
                VStack(alignment: .leading, spacing: Spacing.xs) {
                    HStack(alignment: .firstTextBaseline, spacing: Spacing.m) {
                        mark
                        title(words)
                        Spacer(minLength: 0)
                        time
                    }
                    detail(words).padding(.leading, RailLine.column + Spacing.m)
                }
            }
            .padding(.vertical, TimelineLayout.hold)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(alignment: .topLeading) {
                if case .doing(_, joined: true) = state { RailLine(ends: true) }
            }
        }
        .buttonStyle(.press(.row, dimsWhenDisabled: false))
        .disabled(target == nil)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spoken)
        .accessibilityHint(target == nil ? "" : "Shows it as it happens")
        .sensoryFeedback(trigger: ending) { old, new in
            guard old == nil else { return nil }
            return switch new {
            case .completed: .success
            case .failed: .error
            case .stopped, nil: nil
            }
        }
    }

    // MARK: The mark

    private var mark: some View {
        let (mark, helpers): (StatusMarkState, Int) = switch state {
        case .doing(let status, _): (status.mark, status.helpers)
        case .ended(let end): (end.outcome.mark, 0)
        }
        return RailNode(width: 26) {
            StatusMark(state: mark, size: RailLine.column, helpers: helpers)
                .frame(width: RailLine.column, height: RailLine.column)
        }
        .besideWords()
    }

    private var ending: TurnOutcome? {
        if case .ended(let end) = state { return end.outcome }
        return nil
    }

    // MARK: The words

    /// What the row says.
    private struct Words: Equatable {
        /// Empty while the agent writes: the page says that by itself.
        var text = ""
        var line: StatusLine?
        /// Nothing in particular is being done: between one step and the
        /// next, or before the first.
        var isFiller = false
        var isLive = true

        init(_ state: NowState) {
            switch state {
            case .doing(let status, _):
                switch status.doing {
                case .part(let part):
                    text = part.now
                    line = part.lastLine
                case .speaking:
                    break
                case nil:
                    text = status.text
                    line = status.line
                    isFiller = status.isFiller
                }
            case .ended(let end):
                isLive = false
                text = end.outcome.words
            }
        }

        /// A step's words leave the moment it is over, as it joins the
        /// work above. One that is over in a blink goes straight there and
        /// is never said here.
        static func pace(_ shown: Words, _ next: Words) -> Pace {
            if !next.isLive || next.text.isEmpty || next.isFiller { return .atOnce }
            if next.text == shown.text { return Pace(stay: .milliseconds(300)) }
            return Pace(stay: shown.isFiller ? .zero : .milliseconds(500), settle: .milliseconds(150))
        }
    }

    private func title(_ words: Words) -> some View {
        ZStack(alignment: Alignment(horizontal: .leading, vertical: .firstTextBaseline)) {
            if words.isLive {
                ShimmerText(text: words.text)
                    .lineLimit(1)
                    .id(words.text)
                    .transition(words.isFiller ? .filler : .words)
            } else {
                Text(words.text)
                    .type(.rowTitle, weight: .regular)
                    .foregroundStyle(Palette.textSecondary)
                    .transition(.words)
            }
        }
    }

    /// The row keeps the room for this line while the turn runs, so what
    /// is above it does not move each time there is something to say.
    @ViewBuilder
    private func detail(_ words: Words) -> some View {
        if case .ended(let end) = state {
            if case .failed(let message) = end.outcome {
                Text(message)
                    .type(.subtitle)
                    .lineSpacing(2)
                    .foregroundStyle(Palette.textStrong)
                    .textSelection(.enabled)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
            }
        } else {
            RollingLine(key: words.line?.text ?? "") {
                Text(words.line?.text ?? " ")
                    .type(words.line?.isOutput == true ? .monoSmall : .subtitle)
                    .foregroundStyle(Palette.textTertiary)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
        }
    }

    // MARK: The time

    @ViewBuilder
    private var time: some View {
        Group {
            switch state {
            case .doing(let status, _):
                if let since = status.since {
                    TimelineView(.periodic(from: since, by: 1)) { context in
                        Text(Formats.clock(context.date.timeIntervalSince(since)))
                    }
                }
            case .ended(let end):
                if let detail = end.detail { Text(detail) }
            }
        }
        .type(.caption)
        .monospacedDigit()
        .foregroundStyle(Palette.textTertiary)
        .fixedSize()
    }

    // MARK: Opening it

    private enum Target { case part(String), task(String) }

    private var target: Target? {
        guard case .doing(let status, _) = state else { return nil }
        if case .part(let part)? = status.doing { return .part(part.id) }
        return status.taskID.map(Target.task)
    }

    private func open() {
        switch target {
        case .part(let id): openPart(id)
        case .task(let id): openTask(id)
        case nil: break
        }
    }

    private var spoken: String {
        switch state {
        case .doing(let status, _):
            let words = Words(state)
            return [words.text.isEmpty ? status.text : words.text, words.line?.text].compactMap { $0 }.joined(separator: ": ")
        case .ended(let end):
            var parts = [end.outcome.words, end.detail].compactMap { $0 }
            if case .failed(let message) = end.outcome { parts.append(message) }
            return parts.joined(separator: ", ")
        }
    }
}

// MARK: - The same, from further back

/// What is happening now, for a reader who is somewhere back in the story:
/// the live row's mark and words, small, over the page's end, and a tap
/// goes there. While nothing is under way it is only the way to the end.
struct NowPill: View {
    let status: ThreadStatusState?
    let action: () -> Void

    var body: some View {
        let now = status.flatMap(Now.init)
        Button(action: action) {
            Paced(value: now, pace: Now.pace) { now in
                HStack(spacing: Spacing.s) {
                    if let now {
                        HStack(spacing: Spacing.s) {
                            StatusMark(state: now.mark, size: 14, helpers: now.helpers)
                                .frame(width: 14, height: 14)
                            ZStack(alignment: .leading) {
                                Text(now.text)
                                    .type(.label)
                                    .foregroundStyle(Palette.text)
                                    .lineLimit(1)
                                    .id(now.text)
                                    .transition(.words)
                            }
                            .clipped()
                        }
                        .transition(.words)
                    }
                    Image(systemName: "arrow.down")
                        .icon(.small)
                        .foregroundStyle(Palette.textStrong)
                }
                .padding(.horizontal, Spacing.m + Spacing.xxs)
                .frame(minWidth: 40, minHeight: 40)
                .navGlass(in: .capsule, interactive: true, overPictures: true)
                // It opens and closes around its middle, once the words
                // that leave are gone from where the arrow goes.
                .frame(maxWidth: .infinity)
                .animation(Motion.disclose.delay(Motion.swapOutDuration), value: now)
            }
            .padding(.horizontal, Layout.tapTarget)
            .frame(minHeight: Layout.tapTarget)
        }
        .buttonStyle(.press())
        .accessibilityLabel(now.map { "Now: \($0.text)" } ?? "Go to the end")
        .accessibilityHint(now == nil ? "" : "Goes to the end of the thread and follows it")
    }

    /// What it says while something is under way.
    private struct Now: Equatable {
        var text: String
        var mark: StatusMarkState
        var helpers: Int
        var isFiller = false

        init?(_ status: ThreadStatusState) {
            guard status.isUnderWay else { return nil }
            mark = status.mark
            helpers = status.helpers
            switch status.doing {
            case .part(let part): text = part.now
            case .speaking: text = "Writing"
            case nil:
                text = status.text
                isFiller = status.isFiller
            }
        }

        /// It is read out of the corner of an eye: each thing stays a
        /// while, and the gap between two is not worth a word.
        static func pace(_ shown: Now?, _ next: Now?) -> Pace {
            guard shown != nil, let next else { return .atOnce }
            return Pace(stay: .seconds(1), settle: next.isFiller ? .seconds(1.5) : .milliseconds(200))
        }
    }
}

// MARK: - What it says

private extension ThreadStatusState {
    /// It says only that the turn goes on.
    var isFiller: Bool { mark == .work && helpers == 0 && taskID == nil }
}

private extension WorkPart {
    /// "Running the tests".
    var now: String {
        switch self {
        case .thought: "Thinking"
        case .step(let step): StepWords(step.action).now
        }
    }

    /// The last thing it said: the thought it is in, the line it just
    /// printed. The end of it is enough to find that.
    var lastLine: StatusLine? {
        switch self {
        case .thought(let thought): ThoughtWords.now(String(thought.text.suffix(1_500))).map(StatusLine.note)
        case .step(let step):
            step.output.flatMap { TaskLog.lastLine(of: String($0.suffix(2_000))) }.map(StatusLine.output)
        }
    }
}

private extension AnyTransition {
    /// "Working" says only that nothing has a name just now. The next step
    /// is usually a blink away, so it waits to see that nothing follows.
    static var filler: AnyTransition {
        .asymmetric(
            insertion: .opacity.animation(.easeOut(duration: 0.3).delay(0.7)),
            removal: .opacity.animation(Motion.swapOut))
    }
}

private extension TurnOutcome {
    var words: String {
        switch self {
        case .completed: "Done"
        case .stopped(let reason): reason
        case .failed: "Failed"
        }
    }

    var mark: StatusMarkState {
        switch self {
        case .completed: .done
        case .stopped: .stop
        case .failed: .fail
        }
    }
}

private extension StatusLine {
    var text: String {
        switch self {
        case .output(let text), .note(let text): text
        }
    }

    var isOutput: Bool {
        if case .output = self { return true }
        return false
    }
}
