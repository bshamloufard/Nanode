import SwiftUI

/// The names of what is on the machine, on the glass, and the one that is
/// open. Tapped, a row opens; tapped again it takes the whole page. Pulled,
/// it goes with the finger.
struct MachineRowsView: View {
    let motion: MachineMotion
    let values: [MachineRow: MachineValue]
    let tapped: (MachineRow) -> Void
    /// What a held row offers.
    let menu: (MachineRow) -> RowMenu?

    var body: some View {
        ZStack(alignment: .topLeading) {
            ForEach(MachineRow.allCases) { row in
                MachineRowLabel(row: row, value: values[row], motion: motion)
                    .contentShape(.rect)
                    .onTapGesture { tapped(row) }
                    .gesture(VerticalPan(changed: { motion.pull(row, by: $0) }, ended: { motion.release(by: $0, speed: $1) }))
                    .modifier(HeldMenu(menu: menu(row)))
                    .modifier(RowPlace(row: row, motion: motion))
                    .accessibilityElement(children: .combine)
                    .accessibilityAddTraits(motion.open == row ? [.isButton, .isSelected] : .isButton)
                    .accessibilityHint(hint(row))
                    .accessibilityAction { tapped(row) }
                    .accessibilitySortPriority(row.priority)
            }
        }
        .sensoryFeedback(.selection, trigger: motion.open)
    }

    private func hint(_ row: MachineRow) -> String {
        guard motion.open == row else { return "Shows it" }
        if row == .screen { return "Fills the phone with it, sideways" }
        return motion.isWhole ? "Goes back to all of the machine" : "Makes it larger"
    }
}

/// What a row says of itself, at its other end.
struct MachineValue: Hashable {
    /// The way out of the terminal, whose keys have the bar's place.
    static let done = MachineValue(text: "Done", isBright: true)

    var text = ""
    var added = 0
    var removed = 0
    /// The agent is on it.
    var isAgents = false
    var isBright = false
}

/// What a held row offers, as its page has behind "…".
struct RowMenu {
    var wraps: Binding<Bool>?
    var copy: (() -> Void)?
    var terminals: TerminalAccess?
}

private struct HeldMenu: ViewModifier {
    let menu: RowMenu?

    func body(content: Content) -> some View {
        if let menu {
            content.contextMenu {
                if let wraps = menu.wraps { Toggle("Wrap lines", systemImage: "arrow.turn.down.left", isOn: wraps) }
                if let copy = menu.copy { Button("Copy all", systemImage: "doc.on.doc", action: copy) }
                if let terminals = menu.terminals { TerminalChoices(terminal: terminals) }
            }
        } else {
            content
        }
    }
}

private struct MachineRowLabel: View {
    let row: MachineRow
    let value: MachineValue?
    let motion: MachineMotion

    /// As large as the name's own letters, in a column of its own.
    private static let symbol: CGFloat = 17
    private static let symbolColumn: CGFloat = 22

    var body: some View {
        let isOpen = motion.open == row
        HStack(spacing: 0) {
            Image(systemName: row.symbol)
                .font(.system(size: Self.symbol, weight: .regular))
                .frame(width: Self.symbolColumn)
                .modifier(Lead(row: row, motion: motion, growth: 0.15))
            Text(row.name)
                .type(.headline, weight: isOpen ? .semibold : .regular)
                .foregroundStyle(Palette.text)
                .lineLimit(1)
                .fixedSize()
                .modifier(Lead(row: row, motion: motion, growth: 0.412))
                .padding(.leading, Spacing.l)
            Spacer(minLength: Spacing.xxl)
            if let value {
                words(value)
                    .type(.rowTitle, weight: .regular)
                    .monospacedDigit()
                    .lineLimit(1)
                    .id(value)
                    .transition(.words)
            }
        }
        .foregroundStyle(Palette.text)
        .padding(.leading, Layout.machineEdge)
        .padding(.trailing, Layout.machineTrailing)
        .frame(maxHeight: .infinity)
        .animation(Motion.swapIn, value: value)
    }

    private func words(_ value: MachineValue) -> Text {
        guard value.added + value.removed > 0 else {
            return Text(value.text).foregroundStyle(value.isBright ? Palette.text : value.isAgents ? Tone.agent.color : Palette.textTertiary)
        }
        let added = Text("+\(value.added)").foregroundStyle(Tone.done.color)
        return Text("\(added) \(Text("−\(value.removed)").foregroundStyle(Tone.failed.color))")
    }
}

/// The open row's name grows into the page's title.
private struct Lead: ViewModifier {
    let row: MachineRow
    let motion: MachineMotion
    let growth: CGFloat

    func body(content: Content) -> some View {
        content.scaleEffect(1 + growth * motion.rows.place(of: row).lead, anchor: .leading)
    }
}

/// Puts a row where the motion has it, and out of focus as it goes.
struct RowPlace: ViewModifier {
    let row: MachineRow
    let motion: MachineMotion

    /// The rows and the title over them go equally soft.
    static let blur: CGFloat = 9

    func body(content: Content) -> some View {
        let place = motion.rows.place(of: row)
        content
            .frame(height: motion.rows.rowHeight)
            .soft(1 - place.presence, blur: Self.blur)
            .offset(y: place.y)
            .allowsHitTesting(place.presence > 0.6)
            .accessibilityHidden(place.presence < 0.5)
    }
}

extension MachineRow {
    var name: String {
        switch self {
        case .screen: "Screen"
        case .files: "Files"
        case .changes: "Changes"
        case .terminal: "Terminal"
        case .tasks: "Tasks"
        case .power: "Power and cost"
        }
    }

    var symbol: String {
        switch self {
        case .screen: "display"
        case .files: "folder"
        case .changes: "plus.forwardslash.minus"
        case .terminal: "terminal"
        case .tasks: "checklist"
        case .power: "power"
        }
    }

    /// VoiceOver reads the rows in order, and what is behind the open one
    /// right after it.
    var priority: Double { 50 - 2 * Double(rawValue) }
}

// MARK: - What is seen through the gap

/// Puts a page behind its row: at the gap's top, and only as much of it as
/// the gap shows. It comes in from the edge with the words.
struct BehindRow: ViewModifier {
    let row: MachineRow
    let motion: MachineMotion

    /// How far past the gap it goes on, under the glass's soft edge.
    private static let reach: CGFloat = 14

    func body(content: Content) -> some View {
        let rows = motion.rows, gap = rows.gap(under: row), isSeen = rows.share(row) > 0.003
        let band = Band(from: gap.lowerBound - Self.reach, to: gap.upperBound + Self.reach)
        ZStack(alignment: .topLeading) {
            Palette.pit
            Group {
                if row == .screen {
                    content
                } else {
                    content.frame(height: rows.tallRoom).offset(y: gap.lowerBound)
                }
            }
            .modifier(WordsPlace(motion: motion))
        }
        .clipShape(band)
        .contentShape(band)
        .opacity(isSeen ? motion.arrival.progress.ramp(0.15, 0.7) : 0)
        .allowsHitTesting(motion.open == row && rows.asks.goal == 0)
        .accessibilityHidden(motion.open != row || rows.asks.goal == 1)
        .accessibilitySortPriority(row.priority - 1)
    }
}

/// The stretch of the screen that a gap shows.
private nonisolated struct Band: Shape {
    var from: CGFloat
    var to: CGFloat

    func path(in rect: CGRect) -> Path {
        Path(CGRect(x: rect.minX, y: from, width: rect.width, height: max(0, to - from)))
    }
}

/// Code behind a row. What the gap hides of it can be scrolled to.
struct RowCode: View {
    let document: CodeDocument
    let row: MachineRow
    let motion: MachineMotion
    /// It is being written: its end is kept in sight.
    var isLive = false
    var startsAtEnd = false
    @AppStorage(CodeReader.wrapsKey) private var wraps = true

    @State private var height: CGFloat = 0

    var body: some View {
        CodeBehind(document: document, wraps: wraps, hidden: motion.rows.hidden(row) + (isLive ? 0.18 * motion.rows.room : 0),
                   startsAtEnd: startsAtEnd, isLive: isLive, grew: { height = $0 })
            // More than fits: the lines that were there first go soft.
            .onChange(of: isLive && motion.open == row ? (height / motion.rows.room).ramp(0.45, 0.8) : 0, initial: true) { old, now in
                if old != now { motion.change { $0.setFlow(now, still: $1) } }
            }
    }
}
