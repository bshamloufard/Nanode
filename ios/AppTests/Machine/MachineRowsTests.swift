import CoreGraphics
import Testing

/// Where the rows of the machine's side stand: open, pulled, let go, and
/// with the user's hands on the machine.
struct MachineRowsTests {
    private func rows(open: MachineRow = .changes, height: CGFloat = 874, safeTop: CGFloat = 59) -> MachineRows {
        var rows = MachineRows()
        rows.fit(CGSize(width: 402, height: height), safeTop: safeTop)
        rows.part(at: open, still: true)
        return rows
    }

    private func settle(_ rows: inout MachineRows) {
        for _ in 0..<240 { rows.step(1.0 / 120) }
        #expect(rows.isAtRest)
    }

    @Test(arguments: [667, 844, 874, 956] as [CGFloat])
    func theOpenRowHasAllTheRoomAndTheLastStandsAboveTheBar(height: CGFloat) {
        for open in MachineRow.allCases {
            let rows = rows(open: open, height: height)
            let gap = rows.gap(under: open)
            #expect(abs(gap.upperBound - gap.lowerBound - rows.room) < 0.01)
            #expect(rows.room > 100)
            let last = rows.gap(under: .power)
            #expect(abs(last.upperBound - (height - 111)) < 0.01)
            #expect(rows.holes().count == 1)
        }
    }

    @Test func aPulledRowGoesWithTheFingerAndTurnsRoundAnywhere() {
        var rows = rows()
        let hold = rows.hold(.terminal), start = rows.place(of: .terminal).y
        for distance: CGFloat in [-40, -200, -90, 0] {
            rows.pull(hold, by: distance)
            #expect(abs(rows.place(of: .terminal).y - start - distance) < 0.01)
        }
        #expect(rows.open == .changes)
        // It pushes the open row's gap shut, and its own opens as far.
        rows.pull(hold, by: -rows.room)
        #expect(rows.share(.terminal) == 1 && rows.share(.changes) == 0)
        #expect(rows.whole.value == 0)
    }

    @Test func pulledOnItGoesToTheTitlesPlace() {
        var rows = rows()
        let hold = rows.hold(.terminal)
        rows.pull(hold, by: -rows.room - 110)
        #expect(rows.whole.value > 0.4 && rows.whole.value < 0.6)
        rows.pull(hold, by: -900)
        #expect(rows.whole.value == 1)
        #expect(abs(rows.place(of: .terminal).y + rows.rowHeight / 2 - 111) < 0.01)
        #expect(rows.place(of: .files).presence == 0 && rows.title.presence == 0)
        #expect(abs(rows.gap(under: .terminal).upperBound - (874 - 92)) < 0.01)
    }

    /// The pages behind the rows are laid out by these.
    @Test func thePagesStandStillWhileTheRowsPart() {
        var rows = rows()
        let still = MachineRow.allCases.map(rows.hidden), room = rows.room, tallRoom = rows.tallRoom
        #expect(Set(still) == [tallRoom - room])
        rows.part(at: .terminal)
        while !rows.isAtRest {
            rows.step(1.0 / 120)
            #expect(MachineRow.allCases.map(rows.hidden) == still && rows.room == room && rows.tallRoom == tallRoom)
        }
        // Grown, all of the open one is in sight.
        rows.setWhole(true, still: true)
        #expect(rows.hidden(.terminal) < 1 && rows.hidden(.files) == still[0])
    }

    @Test func theScreenTurnsInsteadOfGrowing() {
        var rows = rows(open: .screen)
        rows.pull(rows.hold(.screen), by: -500)
        #expect(rows.whole.value == 0)
    }

    @Test func letGoTheWidestGapGetsTheRoom() {
        var rows = rows()
        let hold = rows.hold(.terminal)
        rows.pull(hold, by: -100)
        rows.release(hold, by: -100, speed: 0)
        #expect(rows.open == .changes)
        settle(&rows)
        #expect(rows.share(.changes) == 1)
    }

    @Test func aThrowGoesOneStepAtMost() {
        var rows = rows()
        let hold = rows.hold(.terminal)
        rows.pull(hold, by: -60)
        rows.release(hold, by: -60, speed: -20_000)
        settle(&rows)
        #expect(rows.open == .terminal && rows.whole.value == 0)
        let again = rows.hold(.terminal)
        rows.release(again, by: -30, speed: -2_000)
        settle(&rows)
        #expect(rows.open == .terminal && rows.whole.value == 1)
        // And back, only as far as the row's own place.
        let back = rows.hold(.terminal)
        rows.release(back, by: 40, speed: 20_000)
        settle(&rows)
        #expect(rows.open == .terminal && rows.whole.value == 0)
    }

    @Test func withTheUsersHandsOnItTheScreenAndThePadShareThePage() {
        for (height, safeTop, keyboard) in [(667, 20, 260), (844, 47, 335), (956, 62, 346)]
            as [(CGFloat, CGFloat, CGFloat)]
        {
            var rows = rows(open: .screen, height: height, safeTop: safeTop)
            rows.setHands(true, still: true)
            let screen = rows.gap(under: .screen)
            #expect(screen.upperBound - screen.lowerBound >= 170)
            #expect(screen.upperBound <= rows.pad.minY && rows.pad.maxY <= rows.keysTop && rows.pad.height > 90)
            #expect(MachineRow.allCases.allSatisfy { rows.place(of: $0).presence == 0 })
            // Over a keyboard the screen still stands clear of the keys.
            rows.setLift(keyboard: keyboard, still: true)
            #expect(rows.gap(under: .screen).upperBound <= rows.keysTop - rows.lift.value)
        }
    }

    @Test func theWarningClosesTheGlass() {
        var rows = rows(open: .screen)
        #expect(rows.holes().first?.clear == 1)
        rows.setAsks(true, still: true)
        #expect(rows.holes().allSatisfy { $0.clear == 0 })
        #expect(rows.warning.presence == 1)
        #expect(abs(rows.place(of: .files).presence - 0.28) < 0.001)
    }
}
