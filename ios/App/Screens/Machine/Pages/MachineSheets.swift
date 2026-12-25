import SwiftUI

/// What a tap at the machine opens over it: a helper's steps, a task's output.
enum MachineWorkRoute: Identifiable, Hashable {
    case helper(String)
    case task(String)
    var id: Self { self }
}

extension EnvironmentValues {
    @Entry var openWork: Binding<MachineWorkRoute?> = .constant(nil)
}

struct MachineSheets: ViewModifier {
    let thread: MachineThread
    let actions: MachineSideActions
    let openTerminal: (_ terminalID: String) -> Void
    @State private var route: MachineWorkRoute?

    func body(content: Content) -> some View {
        content
            .environment(\.openWork, $route)
            .glassSheet($route) { route in
                switch route {
                case .helper(let id):
                    if let helper = thread.work.helpers.first(where: { $0.id == id }) {
                        AgentSheet(
                            agent: helper,
                            openTerminal: { id in
                                self.route = nil
                                openTerminal(id)
                            },
                            openTask: { self.route = .task($0) })
                    }
                case .task(let id):
                    TaskSheet(threadID: thread.id, taskID: id, tasks: thread.tasks, actions: actions.tasks)
                }
            }
    }
}
