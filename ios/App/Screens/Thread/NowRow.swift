import SwiftUI

/// What the turn is doing this moment, and once it is over how it ended:
/// the one row that stays from the turn's start to its end. What kind of
/// work it is, the line in the header says (`StatusMark`).
///
/// On the left what is being done, in the words a step uses ("Running the
/// tests"), on the right how long the turn has run. Under them the last
/// thing the work itself said: the thought it is in, the line the command
/// just printed. A tap opens that work while it is still going on.
struct NowRow: View {
    let state: NowState
    /// Whether the run it ends is open; nil when there is nothing to fold.
    var isOpen: Bool?
    var toggle: () -> Void = {}
    let openPart: (_ partID: String) -> Void
    let openTask: (_ taskID: String) -> Void

    var body: some View {
        Button(action: open) {
            Paced(value: Words(state), pace: Words.pace) { words in
                VStack(alignment: .leading, spacing: Spacing.xs) {
                    HStack(alignment: .firstTextBaseline, spacing: Spacing.m) {
                        title(words)
                        Spacer(minLength: 0)
                        time
                    }
                    detail(words)
                }
            }
            .padding(.vertical, TimelineLayout.hold)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .buttonStyle(.press(.row, dimsWhenDisabled: false))
        .disabled(target == nil && isOpen == nil)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spoken)
        .accessibilityHint(hint)
        .accessibilityAddTraits(hint.isEmpty ? [] : .isButton)
        .sensoryFeedback(trigger: ending) { old, new in
            guard old == nil else { return nil }
            return switch new {
            case .completed: .success
            case .failed: .error
            case .stopped, nil: nil
            }
        }
    }

    private var hint: String {
        if let isOpen { return isOpen ? "Folds the run into a sentence" : "Shows how it got there" }
        return target == nil ? "" : "Shows it as it happens"
    }

    private var ending: TurnOutcome? {
        if case .ended(let end) = state { return end.outcome }
        return nil
    }

    // MARK: The words

    /// What the row says.
    struct Words: Equatable {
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

        /// Only the line under the words is another.
        private static let sameWords = Pace(stay: .milliseconds(300))
        /// Long enough to be read, and not for one that is over in a blink.
        private static let afterWords = Pace(stay: .milliseconds(500), settle: .milliseconds(150))
        private static let afterFiller = Pace(stay: .zero, settle: .milliseconds(150))

        /// A step's words leave the moment it is over, as it joins the
        /// work above. One that is over in a blink goes straight there and
        /// is never said here.
        static func pace(_ shown: Words, _ next: Words) -> Pace {
            if !next.isLive || next.text.isEmpty || next.isFiller { return .atOnce }
            if next.text == shown.text { return sameWords }
            return shown.isFiller ? afterFiller : afterWords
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
                ending(words.text)
                    .type(.rowTitle, weight: .regular)
                    .textRenderer(TurningChevron(isOpen: isOpen == true))
                    .animation(Motion.disclose, value: isOpen)
                    .transition(.words)
            }
        }
    }

    private func ending(_ words: String) -> Text {
        let isFailure = if case .failed = ending { true } else { false }
        let text = Text(words).foregroundStyle(isFailure ? Tone.failed.color : Palette.textSecondary)
        return isOpen == nil ? text : text.withChevron
    }

    /// The row keeps the room for this line while the turn runs, so what
    /// is above it does not move each time there is something to say.
    @ViewBuilder
    private func detail(_ words: Words) -> some View {
        if case .ended(let end) = state {
            if case .failed(let message) = end.outcome {
                Text(message)
                    .type(.subtitle, leading: .row)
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
        if isOpen != nil { return toggle() }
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

// MARK: - What it says

private extension ThreadStatusState {
    /// It says only that the turn goes on.
    var isFiller: Bool { mark == .think }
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
            insertion: .opacity.animation(Motion.leave.delay(0.7)),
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
