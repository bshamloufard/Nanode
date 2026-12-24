import SwiftUI

/// The run's edits, file under file. Made larger with the machine on, the
/// whole diff takes their place once it is read: that can take a minute.
struct ChangesPage: View {
    let thread: MachineThread
    let motion: MachineMotion
    let diff: (_ threadID: String) async -> Result<[RepoDiffState], WorkspaceProblem>

    @State private var document: CodeDocument?
    @State private var whole: [RepoDiffState]?
    @State private var problem: WorkspaceProblem?
    @State private var attempt = 0

    private struct Shown: Equatable {
        var edits: [StepState]
        var changes: ChangesState?
        var whole: [RepoDiffState]?
    }
    private struct Asked: Equatable {
        var isAsked: Bool
        var attempt: Int
    }

    /// What went wrong, over the changes that were read before.
    private static let problemRoom: CGFloat = 96

    /// The thread has the whole diff only once a turn has ended.
    private var asks: Bool {
        motion.open == .changes && motion.isWhole && thread.isOn && thread.work.changes == nil && whole == nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if asks, let problem {
                Said(problem.text) { attempt += 1 }.frame(maxHeight: Self.problemRoom)
            }
            if let document, !document.text.isEmpty {
                RowCode(document: document, row: .changes, motion: motion)
            } else if thread.work.hasChanges {
                Color.clear
            } else {
                Said("Nothing has been changed yet.")
            }
        }
        .task(id: Asked(isAsked: asks, attempt: attempt)) {
            guard asks else { return }
            problem = nil
            switch await diff(thread.id) {
            case .success(let repos) where !Task.isCancelled: whole = repos
            case .failure(let found) where !Task.isCancelled: problem = found
            default: break
            }
        }
        // What it read stands for the moment it was read at.
        .onChange(of: motion.isWhole) { _, on in if !on { whole = nil } }
        .modifier(Made(id: Shown(edits: thread.work.edits, changes: thread.work.changes, whole: whole), document: $document) {
            let work = thread.work, whole = whole
            return await Task.detached(priority: .userInitiated) {
                CodeDocument(whole.map { DiffState(files: $0.files) } ?? work.diff)
            }.value
        })
    }
}
