import Foundation
import NanodeProto
import NanodeSync
import Testing

// Screenshots and recordings in the thread: a card carries the thumbnail
// made on the phone, and a recording its length (events.md, artifacts).

private extension ThreadScreenState {
    var artifacts: [ArtifactState] {
        entries.compactMap { if case .artifact(let a) = $0 { a } else { nil } }
    }
}

@Suite("Media cards")
struct MediaCardMappingTests {
    static let shot: UUIDString = "0193a6c5-0000-7000-8000-000000000001"
    static let video: UUIDString = "0193a6c5-0000-7000-8000-000000000002"
    static let gone: UUIDString = "0193a6c5-0000-7000-8000-000000000003"

    private func log() throws -> Log {
        var log = Log()
        try log.startTurn()
        try log.add(
            .artifactCreated(
                ArtifactCreated(
                    artifactID: Self.shot, kind: .screenshot, title: "The board", mime: "image/png", bytes: 210_000,
                    stored: true)))
        try log.add(
            .artifactCreated(
                ArtifactCreated(
                    artifactID: Self.video, kind: .video, title: "A game played", mime: "video/mp4", bytes: 3_100_000,
                    durationMs: 42_000, stored: true, expiresAt: Timestamp(Log.start.addingTimeInterval(30 * 86_400)))))
        try log.add(
            .artifactCreated(
                ArtifactCreated(
                    artifactID: Self.gone, kind: .video, title: "Old", mime: "video/mp4", durationMs: 5_000,
                    stored: true,
                    expiresAt: Timestamp(Log.start))))
        return log
    }

    @Test func aMadeThumbnailReachesItsCardAndARecordingItsLength() throws {
        let log = try log()
        var inputs = log.inputs()
        let file = URL(fileURLWithPath: "/tmp/thumb.jpg")
        inputs.thumbnails = [Self.shot.rawValue: file, Self.video.rawValue: file, Self.gone.rawValue: file]

        let cards = ThreadMapper.screen(inputs, now: log.now).artifacts

        #expect(cards.map(\.isPicture) == [true, true, false])
        #expect(cards[0].thumbnail == file)
        #expect(cards[0].length == nil)
        #expect(cards[1].thumbnail == file)
        #expect(cards[1].length == "0:42")
        // Its bytes are gone: no picture, only the record that it was made.
        #expect(cards[2].expired)
        #expect(cards[2].thumbnail == nil)
    }

    @Test func aCardWaitsOnItsPlateUntilTheThumbnailIsMade() throws {
        let log = try log()
        let cards = ThreadMapper.screen(log.inputs(), now: log.now).artifacts
        #expect(cards.allSatisfy { $0.thumbnail == nil })
    }
}
