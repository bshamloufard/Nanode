import SwiftUI

/// The machine's side as it moves: how far it has come in, and where its
/// rows are. It asks the display for frames only while something is on its
/// way; each frame, the few small views that read it move, and nothing else.
@MainActor @Observable
final class MachineMotion {
    private(set) var rows = MachineRows()
    private(set) var arrival = SidePlace.Pose()

    /// The open row, and what is done with it. Apart from `rows`, which
    /// changes with every frame.
    private(set) var open = MachineRow.changes
    private(set) var isWhole = false
    private(set) var isTurned = false
    /// The user opened this row, or made it larger: it stays, whatever the
    /// agent goes on to.
    private(set) var isPicked = false

    @ObservationIgnored private var frames: Frames?
    @ObservationIgnored private var hold: MachineRows.Hold?
    /// Where the agent is, and since when its row is open.
    @ObservationIgnored private var agentRow: MachineRow?
    @ObservationIgnored private var follows: Task<Void, Never>?
    @ObservationIgnored private var openedAt = ContinuousClock.now
    private static let stay = Duration.milliseconds(1_600)
    private var isStill: Bool { UIAccessibility.isReduceMotionEnabled || arrival.progress == 0 }

    /// Counts the times the user began to go back.
    private(set) var leaves = 0

    func arrive(_ pose: SidePlace.Pose) {
        guard arrival != pose else { return }
        if arrival.progress == 1, pose.progress < 1 { leaves += 1 }
        arrival = pose
    }

    func fit(_ size: CGSize, safeTop: CGFloat) {
        rows.fit(size, safeTop: safeTop)
    }

    /// Changes where the rows are going.
    func change(_ edit: (_ rows: inout MachineRows, _ still: Bool) -> Void) {
        edit(&rows, isStill)
        settle()
    }

    // MARK: Which row is open

    /// The user opened a row. The agent's own is followed again.
    func pick(_ row: MachineRow) {
        isPicked = row != agentRow
        part(at: row)
    }

    func setWhole(_ on: Bool) {
        change { $0.setWhole(on, still: $1) }
        if on { isPicked = true } else { isPicked = open != agentRow }
        follow(agentRow)
    }

    /// The agent is on this row now, or on none: then the open one stays.
    func follow(_ row: MachineRow?) {
        if let row { agentRow = row }
        follows?.cancel()
        guard let agentRow, !isPicked, hold == nil, agentRow != open else { return }
        let left = arrival.progress == 0 ? .zero : Self.stay - openedAt.duration(to: .now)
        guard left > .zero else { return part(at: agentRow) }
        follows = Task {
            try? await Task.sleep(for: left)
            if !Task.isCancelled { follow(nil) }
        }
    }

    /// Another visit starts where the agent is.
    func reset() {
        isPicked = false
        rows.setWhole(false, still: true)
        settle()
        follow(nil)
    }

    private func part(at row: MachineRow) {
        openedAt = .now
        change { $0.part(at: row, still: $1) }
    }

    // MARK: A pull

    func pull(_ row: MachineRow, by distance: CGFloat) {
        if hold == nil { hold = rows.hold(row) }
        guard let hold else { return }
        rows.pull(hold, by: distance)
        settle()
    }

    func release(by distance: CGFloat, speed: CGFloat) {
        guard let hold else { return }
        self.hold = nil
        rows.release(hold, by: distance, speed: speed)
        if isStill { rows.finish() }
        openedAt = .now
        isPicked = rows.open != agentRow || rows.whole.goal == 1
        settle()
        follow(nil)
    }

    // MARK: Frames

    private func settle() {
        if open != rows.open { open = rows.open }
        if isWhole != (rows.whole.goal > 0.5) { isWhole.toggle() }
        if isTurned != (rows.turn.goal > 0.5) { isTurned.toggle() }
        if rows.isAtRest {
            frames?.stop()
            frames = nil
        } else if frames == nil {
            frames = Frames { [weak self] seconds in
                guard let self else { return }
                rows.step(seconds)
                settle()
            }
        }
    }
}
