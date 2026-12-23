import CoreGraphics

/// What is on a thread's machine, in the order it stands there.
nonisolated enum MachineRow: Int, CaseIterable, Identifiable, Sendable {
    case screen, files, changes, terminal, tasks, power

    var id: Int { rawValue }
}

/// Where everything on the machine's side stands.
///
/// The rows share out one gap. When nothing moves all of it is under the
/// open row, and what that row opens to is seen through it. A few numbers
/// say how far everything is; every place follows from them, so any of it
/// can be stopped and turned round where it is.
nonisolated struct MachineRows: Sendable, Equatable {
    /// The whole screen, and what its top keeps free.
    private(set) var size = CGSize(width: 402, height: 874)
    private(set) var safeTop: CGFloat = 59

    private(set) var open = MachineRow.changes
    /// Each row's share of the gap.
    private var gaps = MachineRow.allCases.map { Damped($0 == .changes ? 1 : 0, goal: $0 == .changes ? 1 : 0, pace: 10.5) }
    /// How far the open row has the whole page.
    private(set) var whole = Damped(0, pace: 11)
    /// How far the screen is turned to fill the phone.
    private(set) var turn = Damped(0, pace: 11)
    /// How far the screen and the trackpad have taken the rows' room.
    private(set) var hands = Damped(0, pace: 12)
    /// How far what stands at the bottom is raised, for the keyboard.
    private(set) var lift = Damped(0, pace: 12)
    /// How far the warning before taking control is there.
    private(set) var asks = Damped(0, pace: 12)
    /// How far the machine's screen is out of focus, for being off.
    private(set) var mist = Damped(0, pace: 8)
    /// How far the older lines are, for there being more than fits.
    private(set) var flow = Damped(0, pace: 7)

    // MARK: Lengths

    var top: CGFloat { safeTop + 104 }
    var rowHeight: CGFloat { min(48, max(40, (size.height - safeTop - 435) / 6)) }
    /// The gap's height.
    var room: CGFloat { size.height - 111 - top - 6 * rowHeight }
    /// The open row's room once it has the whole page.
    var tallRoom: CGFloat { size.height - 144 - safeTop - rowHeight / 2 }
    /// The bar's top, and that of the keys over it while the user drives.
    var barTop: CGFloat { size.height - 86 }
    var keysTop: CGFloat { barTop - 48 }
    /// The screen's top and height while the user drives. The keyboard
    /// takes the trackpad's room, and more where it must.
    var nearTop: CGFloat { safeTop + 90 }
    func nearHeight(lift: CGFloat) -> CGFloat {
        let near = min(320, max(170, size.height - safeTop - 476))
        return lift > 0 ? min(near, max(120, keysTop - lift - 12 - nearTop)) : near
    }
    /// The screen's size: the gap's, the hands', or the phone's, lying.
    func screenSize(turned: CGFloat, hands: CGFloat? = nil, lift: CGFloat? = nil) -> CGSize {
        let height = CGFloat.mix(room, nearHeight(lift: lift ?? self.lift.value), hands ?? self.hands.value.unit)
        return CGSize(width: .mix(size.width, size.height, turned), height: .mix(height, size.width, turned))
    }
    /// The trackpad, between the screen and the keys.
    var pad: CGRect {
        let top = nearTop + nearHeight(lift: 0) + 14
        return CGRect(x: 20, y: top, width: size.width - 40, height: keysTop - 12 - top)
    }
    /// How much of the open row's page is out of sight.
    func hidden(_ row: MachineRow) -> CGFloat {
        let gap = gap(under: row)
        return tallRoom - max(room, whole.value > 0 ? gap.upperBound - gap.lowerBound : 0)
    }

    mutating func fit(_ size: CGSize, safeTop: CGFloat) {
        (self.size, self.safeTop) = (size, safeTop)
    }

    // MARK: Moves

    /// The rows part at this one.
    mutating func part(at row: MachineRow, still: Bool = false) {
        open = row
        for i in gaps.indices { gaps[i].go(to: i == row.rawValue ? 1 : 0, still: still) }
    }

    mutating func setWhole(_ on: Bool, still: Bool = false) { whole.go(to: on ? 1 : 0, still: still) }
    mutating func setTurned(_ on: Bool, still: Bool = false) { turn.go(to: on ? 1 : 0, still: still) }
    mutating func setHands(_ on: Bool, still: Bool = false) { hands.go(to: on ? 1 : 0, still: still) }
    /// `keyboard`: how much of the screen it covers, from the bottom.
    mutating func setLift(keyboard: CGFloat, still: Bool = false) { lift.go(to: max(0, keyboard - 30), still: still) }
    mutating func setAsks(_ on: Bool, still: Bool = false) { asks.go(to: on ? 1 : 0, still: still) }
    mutating func setMist(_ on: Bool, still: Bool = false) { mist.go(to: on ? 1 : 0, still: still) }
    mutating func setFlow(_ share: CGFloat, still: Bool = false) { flow.go(to: share, still: still) }

    var isAtRest: Bool {
        gaps.allSatisfy(\.isAtRest) && [whole, turn, hands, lift, asks, mist, flow].allSatisfy(\.isAtRest)
    }

    /// Everything where it is going, at once.
    mutating func finish() {
        for i in gaps.indices { gaps[i].jump(to: gaps[i].goal) }
        whole.jump(to: whole.goal)
    }

    mutating func step(_ seconds: CGFloat) {
        for i in gaps.indices { gaps[i].step(seconds) }
        whole.step(seconds)
        turn.step(seconds)
        hands.step(seconds)
        lift.step(seconds)
        asks.step(seconds)
        mist.step(seconds)
        flow.step(seconds)
    }

    // MARK: A pull

    /// How the rows stood as a finger took one.
    struct Hold: Sendable, Equatable {
        fileprivate var row: Int
        fileprivate var gaps: [CGFloat]
        fileprivate var whole: CGFloat
    }

    func hold(_ row: MachineRow) -> Hold {
        Hold(row: row.rawValue, gaps: gaps.map(\.value), whole: whole.value)
    }

    /// The row goes with the finger, point for point, and pushes those in
    /// its way. Pulled up further than open, it goes on to the title's place.
    mutating func pull(_ hold: Hold, by distance: CGFloat) {
        let (shares, all) = shares(hold, by: distance)
        for i in gaps.indices { gaps[i].jump(to: shares[i]) }
        whole.jump(to: all)
        open = Self.widest(shares)
    }

    /// Let go: the widest gap gets all the room, after the row has gone on
    /// with the speed it had. A throw goes one step at most.
    mutating func release(_ hold: Hold, by distance: CGFloat, speed: CGFloat) {
        let speed = min(2_600, max(-2_600, speed)), further = distance + 0.19 * speed
        let now = shares(hold, by: distance), then = shares(hold, by: further)
        let isDeep = hold.whole > 0 || now.whole > 0
        part(at: Self.widest(isDeep ? now.gaps : then.gaps))
        if isDeep {
            whole.go(to: then.whole > 0.5 ? 1 : 0, speed: -speed / fall(hold.row))
        } else {
            whole.go(to: 0)
            if hold.row > 0 { gaps[hold.row - 1].go(to: gaps[hold.row - 1].goal, speed: speed / room) }
            gaps[hold.row].go(to: gaps[hold.row].goal, speed: -speed / room)
        }
    }

    /// How far a pulled row still goes once it is open.
    private func fall(_ row: Int) -> CGFloat { 52 + rowHeight * (CGFloat(row) + 0.5) }

    private func shares(_ hold: Hold, by distance: CGFloat) -> (gaps: [CGFloat], whole: CGFloat) {
        let fall = fall(hold.row), up = distance < 0
        // Down from the whole page: first back to the row's own place.
        let back = min(hold.whole * fall, max(0, distance))
        var left = abs(distance - back) / room, gaps = hold.gaps
        let into = up ? hold.row : hold.row - 1
        if gaps.indices.contains(into) {
            var from = up ? hold.row - 1 : hold.row
            while gaps.indices.contains(from), left > 0 {
                let taken = min(gaps[from], left)
                gaps[from] -= taken
                gaps[into] += taken
                left -= taken
                from += up ? -1 : 1
            }
        }
        // The screen does not grow like this: it turns.
        let grows = up && hold.row != MachineRow.screen.rawValue && gaps[hold.row] > 0.999
        return (gaps, min(1, max(0, hold.whole + ((grows ? left * room : 0) - back) / fall)))
    }

    private static func widest(_ shares: [CGFloat]) -> MachineRow {
        MachineRow(rawValue: shares.indices.max { shares[$0] < shares[$1] } ?? 0) ?? .screen
    }

    // MARK: Places

    /// Something that is there as far as `presence` says, and out of focus
    /// for the rest.
    struct Place: Sendable, Equatable {
        var y: CGFloat
        var presence: CGFloat = 1
        /// How far the row is on its way to being the page's title.
        var lead: CGFloat = 0
    }

    func share(_ row: MachineRow) -> CGFloat { gaps[row.rawValue].value.unit }

    private func start(_ row: MachineRow) -> CGFloat {
        let i = row.rawValue
        return top + rowHeight * CGFloat(i) + room * gaps[..<i].reduce(0) { $0 + $1.value }
    }

    /// How much of the gap is above a row.
    private func above(_ row: MachineRow) -> CGFloat {
        gaps[..<row.rawValue].reduce(0) { $0 + $1.value.unit }.unit
    }

    /// How far the open row has gone towards the title's place.
    private var rise: CGFloat {
        guard whole.value > 0 else { return 0 }
        let all = MachineRow.allCases.reduce(0) { $0 + share($1) }
        let place = MachineRow.allCases.reduce(0) { $0 + start($1) * share($1) } / max(all, 0.001)
        return whole.value.unit * (safeTop + 52 - rowHeight / 2 - place)
    }

    func place(of row: MachineRow) -> Place {
        let whole = whole.value.unit, hands = hands.value.unit, own = share(row)
        let gone = max(hands, turn.value.unit, whole * (1 - own))
        let y = start(row) + .mix(rise - 26 * hands, 130 * whole + 70 * hands, above(row))
        return Place(y: y, presence: (1 - gone.ramp(0, 0.62)) * (1 - 0.72 * asks.value.unit), lead: whole * own)
    }

    var title: Place {
        let gone = max(whole.value.unit, turn.value.unit)
        return Place(y: -22 * whole.value.unit, presence: (1 - gone.ramp(0, 0.45)) * (1 - 0.72 * asks.value.unit))
    }

    var warning: Place {
        let there = asks.value.unit
        return Place(y: 14 * (1 - there), presence: there.smooth(0.3, 1))
    }

    /// Where what is behind a row can be seen.
    func gap(under row: MachineRow) -> ClosedRange<CGFloat> {
        let own = share(row), whole = whole.value.unit, hands = hands.value.unit
        var from = start(row) + rowHeight + rise * (1 - above(row))
        var to = CGFloat.mix(from + room * own, size.height - 92 - lift.value, whole * own)
        if row == open {
            from = .mix(from, nearTop, hands)
            to = .mix(to, nearTop + nearHeight(lift: lift.value), hands)
        }
        if row == .screen {
            // Turned, it is all there is to see.
            from = .mix(from, -60, turn.value.unit)
            to = .mix(to, size.height + 60, turn.value.unit)
        }
        return from...max(from, to)
    }

    /// Where the glass is clear, and how clear. `arrived`: how far the side
    /// has come in.
    func holes(arrived: CGFloat = 1) -> [GlassHole] {
        MachineRow.allCases.compactMap { row in
            let own = share(row)
            guard own > 0.003 else { return nil }
            var clear = own.ramp(0, 0.34) * arrived.smooth(0.4, 1) * (1 - asks.value.unit)
            if row == .screen { clear *= 1 - mist.value.unit }
            let gap = gap(under: row)
            return GlassHole(from: gap.lowerBound, to: gap.upperBound, clear: clear, fades: row == open ? flow.value.unit : 0)
        }
    }
}

/// A clear place in a pane of glass, right across it.
nonisolated struct GlassHole: Sendable, Equatable {
    var from: CGFloat
    var to: CGFloat
    /// 0 is as soft as the glass, 1 all clear.
    var clear: CGFloat
    /// How far its upper part goes soft, for lines that were read already.
    var fades: CGFloat = 0
}

nonisolated extension CGFloat {
    static func mix(_ a: CGFloat, _ b: CGFloat, _ t: CGFloat) -> CGFloat { a + (b - a) * t }

    /// Held between 0 and 1.
    var unit: CGFloat { Swift.min(1, Swift.max(0, self)) }

    /// 0 at `a`, 1 at `b`, straight in between.
    func ramp(_ a: CGFloat, _ b: CGFloat) -> CGFloat { ((self - a) / (b - a)).unit }

    /// The same, easing at both ends.
    func smooth(_ a: CGFloat, _ b: CGFloat) -> CGFloat {
        let t = ramp(a, b)
        return t * t * (3 - 2 * t)
    }
}
