import CoreGraphics

/// How much of a question the user has had on the screen.
nonisolated struct QuestionView: Sendable, Equatable {
    private(set) var isOnPage = false
    private var sawTop = false
    private var sawBottom = false

    var isRead: Bool { sawTop && sawBottom }

    mutating func stands(at top: CGFloat, to bottom: CGFloat, height: CGFloat) {
        isOnPage = bottom > 0 && top < height
        // Half a point: where it stands is on whole pixels.
        if top >= -0.5, top < height { sawTop = true }
        if bottom <= height + 0.5, bottom > 0 { sawBottom = true }
    }
}
