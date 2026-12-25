import SwiftUI

/// The boxes the line is drawn for. It has none smaller than a row's.
nonisolated enum LineSize: Hashable, Sendable {
    case row, header
    /// The header's panel, and the header as it grows into it.
    case panel

    var box: CGSize {
        switch self {
        case .row: CGSize(width: 33, height: 22)
        case .header: CGSize(width: 48, height: 32)
        case .panel: CGSize(width: 192, height: 128)
        }
    }

    var stroke: CGFloat {
        switch self {
        case .row: 1.9
        case .header: 2
        case .panel: 4.6
        }
    }

    /// How thick the line is on its way from the header to the panel.
    static func stroke(at width: CGFloat) -> CGFloat {
        let from = LineSize.header, to = LineSize.panel
        return from.stroke + (to.stroke - from.stroke) * (width - from.box.width) / (to.box.width - from.box.width)
    }
    var scale: CGFloat { box.width / 120 }
    /// How wide a dot is, in strokes.
    static let dot: CGFloat = 1.92

    func line(_ drawing: LineDrawing) -> CGPath {
        drawing.line(scale, around: CGPoint(x: box.width / 2, y: box.height / 2))
    }

    func dots(_ drawing: LineDrawing, after last: LineDrawing? = nil) -> CGPath {
        drawing.dots(
            scale, around: CGPoint(x: box.width / 2, y: box.height / 2), width: Self.dot * stroke / scale, after: last)
    }
}

extension StatusMarkState {
    /// Nothing is under way, so nothing moves.
    nonisolated var isStill: Bool { self == .rest || self == .sleep }

    var color: Color {
        switch self {
        case .boot, .think, .read, .write, .look, .test, .work, .help, .ship: Tone.agent.color
        case .ask: Tone.user.color
        case .done: Tone.done.color
        case .fail: Tone.failed.color
        case .rest, .sleep, .wait, .stop, .offline: Palette.textTertiary
        }
    }
}
