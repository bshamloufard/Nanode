/// The key row's keys.
enum TerminalKey: String, Identifiable {
    case esc, tab, ctrl, left, up, down, right, pipe, slash, tilde, dash

    var id: String { rawValue }
    var label: String {
        switch self {
        case .esc: "esc"
        case .tab: "tab"
        case .ctrl: "ctrl"
        case .left: "←"
        case .up: "↑"
        case .down: "↓"
        case .right: "→"
        case .pipe: "|"
        case .slash: "/"
        case .tilde: "~"
        case .dash: "-"
        }
    }
    var spoken: String {
        switch self {
        case .esc: "Escape"
        case .tab: "Tab"
        case .ctrl: "Control"
        case .left: "Left arrow"
        case .up: "Up arrow"
        case .down: "Down arrow"
        case .right: "Right arrow"
        case .pipe: "Pipe"
        case .slash: "Slash"
        case .tilde: "Tilde"
        case .dash: "Dash"
        }
    }
}
