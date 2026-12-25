import SwiftUI

/// The machine's side as it moves: how far it has come in, and where its
/// rows are. It asks the display for frames only while something is on its
/// way; each frame, the few small views that read it move, and nothing else.
@MainActor @Observable
final class MachineMotion {
    private(set) var rows = MachineRows()
    private(set) var arrival = SidePlace.Pose()

    /// The open row, and what is done with it. Apart from `rows`, which
    /// changes with every frame. It is the screen until the user opens
    /// another: code is never what they are shown first.
    private(set) var open = MachineRow.screen
    private(set) var isWhole = false
    private(set) var isTurned = false

    /// What the pages behind the rows are laid out by, apart from `rows`
    /// too: of these only what is out of sight ever changes with a frame,
    /// and that only while a page grows.
    private(set) var room: CGFloat = 0
    private(set) var tallRoom: CGFloat = 0
    /// How far what stands at the bottom is to be raised, for the keyboard.
    private(set) var lift: CGFloat = 0
    private var hidden = MachineRow.allCases.map { _ in CGFloat.zero }

    /// How much of a row's page is out of sight.
    func hidden(_ row: MachineRow) -> CGFloat { hidden[row.rawValue] }

    @ObservationIgnored private var frames: Frames?
    @ObservationIgnored private var hold: MachineRows.Hold?
    private var isStill: Bool { UIAccessibility.isReduceMotionEnabled || arrival.progress == 0 }

    /// Counts the times the user began to go back.
    private(set) var leaves = 0

    func arrive(_ pose: SidePlace.Pose) {
        guard arrival != pose else { return }
        if arrival.progress == 1, pose.progress < 1 { leaves += 1 }
        arrival = pose
    }

    init() { measure() }

    func fit(_ size: CGSize, safeTop: CGFloat) {
        rows.fit(size, safeTop: safeTop)
        measure()
    }

    /// Changes where the rows are going.
    func change(_ edit: (_ rows: inout MachineRows, _ still: Bool) -> Void) {
        edit(&rows, isStill)
        settle()
    }

    // MARK: Which row is open

    func pick(_ row: MachineRow) {
        change { $0.part(at: row, still: $1) }
    }

    func setWhole(_ on: Bool) {
        change { $0.setWhole(on, still: $1) }
    }

    /// Another visit starts at the screen.
    func reset() {
        rows.setWhole(false, still: true)
        rows.part(at: .screen, still: true)
        settle()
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
        settle()
    }

    // MARK: Frames

    private func measure() {
        if room != rows.room { room = rows.room }
        if tallRoom != rows.tallRoom { tallRoom = rows.tallRoom }
        if lift != rows.lift.goal { lift = rows.lift.goal }
        let hidden = MachineRow.allCases.map(rows.hidden)
        if hidden != self.hidden { self.hidden = hidden }
    }

    private func settle() {
        if open != rows.open { open = rows.open }
        if isWhole != (rows.whole.goal > 0.5) { isWhole.toggle() }
        if isTurned != (rows.turn.goal > 0.5) { isTurned.toggle() }
        measure()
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
