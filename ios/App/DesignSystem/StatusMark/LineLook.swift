import SwiftUI

/// The boxes the line is drawn for. It has none smaller than a row's.
nonisolated enum LineSize: Hashable, Sendable {
    case row, header

    var box: CGSize { self == .row ? CGSize(width: 33, height: 22) : CGSize(width: 48, height: 32) }
    var stroke: CGFloat { self == .row ? 1.9 : 2 }
    var scale: CGFloat { box.width / 120 }

    func line(_ drawing: LineDrawing) -> CGPath {
        drawing.line(scale, around: CGPoint(x: box.width / 2, y: box.height / 2))
    }

    func dots(_ drawing: LineDrawing, after last: LineDrawing? = nil) -> CGPath {
        drawing.dots(scale, around: CGPoint(x: box.width / 2, y: box.height / 2), width: 1.92 * stroke / scale, after: last)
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
