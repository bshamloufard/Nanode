import SwiftUI

/// The thread's composer. While a turn is open it says "Steer the agent" and,
/// while the user writes, offers two send modes: Queue (the default;
/// delivered when the agent would otherwise stop) and Steer (delivered at
/// the next point it can take it).
struct Composer: View {
    let turnOpen: Bool
    /// The thread's: it places the composer on the keyboard while the
    /// user writes, and a decision's "Reply instead" opens it.
    @Binding var writing: Bool
    let send: (String, SendMode) -> Void

    @State private var mode: SendMode = .queue
    @Environment(\.mainPanelDisplaced) private var displaced

    var body: some View {
        ComposerBar(
            prompt: turnOpen ? "Steer the agent" : "Message the agent",
            writing: $writing,
            send: submit
        ) {
            if turnOpen {
                modeMenu.inBar()
            }
        }
        .onChange(of: displaced) { _, away in
            if away { writing = false }
        }
        .onChange(of: turnOpen) { _, open in
            if !open { mode = .queue }
        }
    }

    private var modeMenu: some View {
        Menu {
            Section("Send as") {
                Button {
                    mode = .queue
                } label: {
                    Label {
                        Text("Queue")
                        Text("Delivered when the agent would otherwise stop")
                    } icon: {
                        Image(systemName: mode == .queue ? "checkmark" : "text.append")
                    }
                }
                Button {
                    mode = .steer
                } label: {
                    Label {
                        Text("Steer")
                        Text("Delivered at the next point the agent can take it")
                    } icon: {
                        Image(systemName: mode == .steer ? "checkmark" : "arrow.turn.down.right")
                    }
                }
            }
        } label: {
            ChipLabel(
                text: mode == .steer ? "Steer" : "Queue",
                systemImage: mode == .steer ? "arrow.turn.down.right" : "text.append",
                isOn: mode == .steer)
        }
        .accessibilityLabel("Send mode: \(mode == .steer ? "Steer" : "Queue")")
    }

    private func submit(_ text: String) {
        send(text, turnOpen ? mode : .queue)
        mode = .queue
    }
}
