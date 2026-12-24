import SwiftUI

/// The running tasks of a thread, above its composer: one chip each,
/// the oldest first, so a new one arrives at the end. A chip is the trace
/// of what the task wrote lately and its title; a tap opens its output.
///
/// With nothing running there is no dock: at rest the thread looks as it
/// always did. A task that ends keeps its chip a few seconds with how it
/// ended, so the ending is seen where the task was, then the chip leaves.
struct TaskDock: View {
    let tasks: TasksState
    let open: (_ taskID: String) -> Void

    /// Tasks that just ended, still shown.
    @State private var leaving: [TaskRowState] = []
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// How long an ended task keeps its chip.
    private static let linger: Duration = .seconds(4)
    private static let titleLimit = 22

    private var chips: [TaskRowState] {
        let running = Set(tasks.running.map(\.id))
        return (tasks.running + leaving.filter { !running.contains($0.id) })
            .sorted { $0.startedAt < $1.startedAt }
    }

    var body: some View {
        let chips = chips
        Group {
            if !chips.isEmpty {
                ScrollView(.horizontal) {
                    GlassEffectContainer(spacing: Spacing.s) {
                        HStack(spacing: Spacing.s) {
                            ForEach(chips) { task in
                                chip(task)
                                    .transition(reduceMotion ? .opacity : .pop)
                            }
                        }
                    }
                    .padding(.horizontal, Layout.edge)
                }
                .scrollIndicators(.hidden)
                .scrollClipDisabled()
                .frame(height: Layout.tapTarget)
                .transition(.opacity.combined(with: .offset(y: Spacing.s)))
            }
        }
        .animation(Motion.pop(reduced: reduceMotion), value: chips.map(\.id))
        .onChange(of: tasks.running.map(\.id)) { old, new in
            // What stopped running and is now among the ended: it stays a
            // moment. (A task that vanished without an end just goes.)
            for id in old where !new.contains(id) {
                guard let ended = tasks.ended.first(where: { $0.id == id }) else { continue }
                leaving.append(ended)
                Task {
                    try? await Task.sleep(for: Self.linger)
                    leaving.removeAll { $0.id == id }
                }
            }
        }
    }

    private func chip(_ task: TaskRowState) -> some View {
        let frozen = tasks.reach == .asleep
        return Button {
            open(task.id)
        } label: {
            HStack(spacing: Spacing.s) {
                TaskMark(status: task.status, activity: task.activity, frozen: frozen)
                Text(task.title.cut(Self.titleLimit))
                    .type(.label)
                    .foregroundStyle(Palette.text)
                    .lineLimit(1)
            }
            .padding(.leading, Spacing.m)
            .padding(.trailing, Spacing.l)
            .frame(height: Layout.control)
            .navGlass(in: .capsule, interactive: true)
            .frame(minHeight: Layout.tapTarget)
            .contentShape(.rect)
        }
        .buttonStyle(.press())
        .accessibilityLabel(label(task, frozen: frozen))
        .accessibilityHint("Shows the task's output")
    }

    private func label(_ task: TaskRowState, frozen: Bool) -> String {
        if task.status.isRunning {
            return "\(task.title), \(frozen ? "paused with the machine" : "running")"
        }
        return "\(task.title), \(task.statusText)"
    }
}
