import SwiftUI

/// The thread's composer. While a turn is open it says "Steer the agent" and
/// offers two send modes: Queue (the default; delivered when the agent would
/// otherwise stop) and Steer (delivered at the next point it can take it).
struct Composer: View {
    let turnOpen: Bool
    @Binding var focusRequest: Bool
    let send: (String, SendMode) -> Void

    @State private var draft = ""
    @State private var mode: SendMode = .queue
    @FocusState private var focused: Bool
    @Environment(\.mainPanelDisplaced) private var displaced

    private var canSend: Bool { !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    var body: some View {
        HStack(alignment: .bottom, spacing: 0) {
            if turnOpen {
                modeMenu
                    .inBar()
                    .transition(.scale(scale: 0.6).combined(with: .opacity))
            }
            TextField(
                "",
                text: $draft,
                prompt: Text(turnOpen ? "Steer the agent" : "Message the agent").foregroundStyle(Palette.textTertiary),
                axis: .vertical
            )
            .type(.body)
            .foregroundStyle(Palette.text)
            .lineLimit(1...5)
            .focused($focused)
            // On a chip's label; beside the mode chip, a chip's gap from it.
            .padding(.leading, turnOpen ? Spacing.xs : Layout.barText)
            .padding(.vertical, Spacing.m)
            .frame(minHeight: Layout.tapTarget)
            .contentShape(Rectangle())
            .onTapGesture { focused = true }
            .accessibilityLabel("Message")
            SendButton(enabled: canSend, action: submit)
        }
        .padding(Layout.barInset)
        .floatingBar()
        .animation(Motion.pop(), value: turnOpen)
        .onChange(of: displaced) { _, away in
            if away { focused = false }
        }
        .onChange(of: focusRequest) { _, wants in
            if wants {
                focused = true
                focusRequest = false
            }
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
                tint: mode == .steer ? Palette.blue : nil)
        }
        .accessibilityLabel("Send mode: \(mode == .steer ? "Steer" : "Queue")")
    }

    private func submit() {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        send(text, turnOpen ? mode : .queue)
        draft = ""
        mode = .queue
    }
}
