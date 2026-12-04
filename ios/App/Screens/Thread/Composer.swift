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
        HStack(alignment: .bottom, spacing: 8) {
            if turnOpen {
                modeMenu
                    .transition(.scale(scale: 0.6).combined(with: .opacity))
            }
            TextField(
                "",
                text: $draft,
                prompt: Text(turnOpen ? "Steer the agent" : "Message the agent").foregroundStyle(Palette.text(0.4)),
                axis: .vertical
            )
            .type(.body)
            .foregroundStyle(Palette.text)
            .lineLimit(1...5)
            .focused($focused)
            .padding(.leading, turnOpen ? 0 : 8)
            .padding(.vertical, 12)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
            .onTapGesture { focused = true }
            .accessibilityLabel("Message")
            SendButton(enabled: canSend, action: submit)
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 6)
        .frame(minHeight: 56)
        .navGlass(in: .rect(cornerRadius: 28, style: .continuous))
        .shadow(color: .black.opacity(0.4), radius: 15, y: 10)
        .animation(.spring(duration: 0.35, bounce: 0.3), value: turnOpen)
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
            HStack(spacing: 5) {
                Image(systemName: mode == .steer ? "arrow.turn.down.right" : "text.append")
                    .font(.system(size: 12, weight: .semibold))
                Text(mode == .steer ? "Steer" : "Queue")
                    .type(.label)
            }
            .foregroundStyle(mode == .steer ? Palette.blue : Palette.text(0.8))
            .padding(.horizontal, 12)
            .frame(height: 36)
            .background(mode == .steer ? Palette.blue.opacity(0.14) : Palette.quietFill, in: .capsule)
            .frame(minHeight: 44)
            .contentShape(.rect)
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
