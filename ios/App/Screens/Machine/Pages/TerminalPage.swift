import SwiftUI

/// What the agent ran and what it printed. It is no shell; made larger with
/// the machine on, the terminal is.
struct TerminalPage: View {
    let thread: MachineThread
    let motion: MachineMotion
    let shell: TerminalAccess?
    @State private var document: CodeDocument?

    private var isLive: Bool { thread.work.commands.last?.status == .running }

    var body: some View {
        ZStack(alignment: .topLeading) {
            if let shell {
                TerminalScreen(terminal: shell)
                    .frame(height: max(0, motion.tallRoom - motion.lift))
                    .transition(.words)
            } else if let document, !document.text.isEmpty {
                RowCode(document: document, row: .terminal, motion: motion, isLive: isLive, startsAtEnd: true)
                    .transition(.words)
            } else if thread.work.commands.isEmpty {
                Said("Nothing has run yet.")
            }
        }
        .animation(Motion.swapIn, value: shell == nil)
        .modifier(
            MadeInTurn(id: thread.work.commands, document: $document) {
                let commands = thread.work.commands
                return await .made {
                    CodeDocument(commands.map { CodeRun(command: $0.command ?? "", output: $0.output ?? "") })
                }
            })
    }
}
