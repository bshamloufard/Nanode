import Foundation
import Testing

/// The line bends as it was drawn: `line.json` holds what the design's own
/// code draws, for a box 120 wide and 80 high.
@Suite struct LineTests {
    private struct Drawn: Decodable {
        var acts: [String: Act]
        var turns: [Turn]

        struct Act: Decodable {
            var drawings: Double, still: Double
            var frames: [Frame]
        }

        struct Frame: Decodable {
            var at: Double
            /// Every twelfth joint.
            var points: [[Double]]
            /// x, y, lid, size.
            var eyes: [[Double]]
            /// The helpers' dots.
            var more: [[Double]]?
        }

        struct Turn: Decodable {
            var from: String, at: Double, to: String
            var frames: [Step]

            struct Step: Decodable { var after: Double, points: [[Double]] }
        }
    }

    private final class Here {}

    private func drawn() throws -> Drawn {
        let url = try #require(Bundle(for: Here.self).url(forResource: "line", withExtension: "json"))
        return try JSONDecoder().decode(Drawn.self, from: Data(contentsOf: url))
    }

    /// The design calls the machine's start "wake".
    private func state(_ name: String) throws -> StatusMarkState {
        try #require(name == "wake" ? .boot : StatusMarkState(rawValue: name))
    }

    private func apart(_ a: [[Double]], _ b: [CGPoint]) -> Double {
        zip(a, b).map { hypot($0[0] - $1.x, $0[1] - $1.y) }.max() ?? 0
    }

    private func joints(_ drawing: LineDrawing) -> [CGPoint] {
        stride(from: 0, through: 168, by: 12).map { drawing.pose.points[$0] }
    }

    @Test func everyActIsAsDrawn() throws {
        let acts = try drawn().acts
        #expect(acts.count == StatusMarkState.allCases.count)
        for (name, drawn) in acts {
            let act = try state(name).act
            #expect(act.length == drawn.drawings && act.still == drawn.still, "\(name)")
            for frame in drawn.frames {
                let mine = act.drawing(frame.at, helpers: 2)
                #expect(apart(frame.points, joints(mine)) < 0.15, "\(name) at \(frame.at)")
                #expect(
                    apart(frame.eyes, mine.dots.map { CGPoint(x: $0.x, y: $0.y) }) < 0.15,
                    "\(name)'s dots at \(frame.at)")
                #expect(
                    zip(frame.eyes, mine.dots).allSatisfy { ($0[2] == 1) == $1.isShut }, "\(name)'s lids at \(frame.at)"
                )
                #expect(
                    apart(frame.more ?? [], mine.helpers.map { CGPoint(x: $0.x, y: $0.y) }) < 0.15,
                    "\(name)'s helpers at \(frame.at)")
            }
        }
    }

    @Test func itBendsFromAnyDrawingIntoTheNextStatus() throws {
        for turn in try drawn().turns {
            let from = try state(turn.from).act.drawing(turn.at), to = try state(turn.to).act.drawing(0)
            for step in turn.frames {
                #expect(
                    apart(step.points, joints(from.home(to: to, after: step.after))) < 0.15,
                    "\(turn.from) to \(turn.to) after \(step.after)")
            }
        }
    }

    /// iOS takes a Live Activity's path from one drawing to the next only
    /// if both have the same parts.
    @Test(arguments: StatusMarkState.allCases) func theLockScreensDrawingsHaveTheSameParts(_ state: StatusMarkState) {
        let sizes = (0..<4).map { PointPath(path: LineSize.row.line(state.beat($0))).points.count }
        #expect(Set(sizes).count == 1)
    }
}
