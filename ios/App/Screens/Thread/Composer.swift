import SwiftUI

/// The thread's composer. While the user writes it shows the model the
/// thread's next turn runs on, to change it. While a turn is open it says
/// "Steer the agent" and offers two send modes: Queue (the default;
/// delivered when the agent would otherwise stop) and Steer (delivered at
/// the next point it can take it); with nothing written, send stops it.
struct Composer: View {
    let turnOpen: Bool
    /// Nil hides the model chip.
    let model: ThreadModelState?
    /// The thread's: it places the composer on the keyboard while the
    /// user writes, and a decision's "Reply instead" opens it.
    @Binding var writing: Bool
    let send: (String, SendMode) -> Void
    /// Stops the open turn.
    let stop: () -> Void
    let changeModel: (String, String?) -> Void

    @State private var mode: SendMode = .queue
    @State private var pickingModel = false
    /// What the model sheet edits; sent when it closes.
    @State private var pickedModelID: String?
    @State private var pickedEffort: String?
    @Environment(PanelMotion.self) private var motion

    var body: some View {
        ComposerBar(
            prompt: turnOpen ? "Steer the agent" : "Message the agent",
            writing: $writing,
            send: submit,
            stop: turnOpen ? stop : nil
        ) {
            if let model {
                ModelChip(model: model.current, effort: model.effort) {
                    pickedModelID = model.current.id
                    pickedEffort = model.effort
                    writing = false
                    pickingModel = true
                }
            }
            if turnOpen {
                modeMenu.inBar()
            }
        }
        .onChange(of: motion.mainPanelDisplaced) { _, away in
            if away { writing = false }
        }
        .onChange(of: turnOpen) { _, open in
            if !open { mode = .queue }
        }
        // The model is picked while writing: once its sheet closes, the
        // pick goes to the server and the user is writing again.
        .onChange(of: pickingModel) { _, picking in
            guard !picking else { return }
            commitModel()
            writing = true
        }
        .glassSheet(isPresented: $pickingModel, look: .rising) {
            ModelSheet(models: model?.models ?? [], modelID: $pickedModelID, effort: $pickedEffort)
        }
    }

    /// Only a change is sent, with an effort the model takes.
    private func commitModel() {
        guard let model, let id = pickedModelID else { return }
        let chosen = model.models.first { $0.id == id } ?? model.current
        let effort = chosen.requestEffort(pickedEffort)
        guard chosen.id != model.current.id || effort != model.effort else { return }
        changeModel(chosen.id, effort)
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
