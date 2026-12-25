import Testing

/// What a view asks frames for can go away in the middle of a move.
@MainActor
struct FramesTests {
    @Test func framesEndWhenNobodyHoldsThem() {
        weak var left: Frames?
        do {
            let frames = Frames { _ in }
            left = frames
        }
        #expect(left == nil, "the display still calls it, at its full rate and for good")
    }

    @Test func heldFramesStepUntilTheyAreStopped() async throws {
        var steps = 0
        let frames = Frames { _ in steps += 1 }
        for _ in 0..<200 where steps < 2 { try await Task.sleep(for: .milliseconds(10)) }
        #expect(steps >= 2)
        frames.stop()
        let taken = steps
        try await Task.sleep(for: .milliseconds(100))
        #expect(steps == taken)
    }
}
