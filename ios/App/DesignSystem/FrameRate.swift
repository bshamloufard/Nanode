import QuartzCore

/// The only two kinds of rate the app asks the display for.
extension CAFrameRateRange {
    /// For what moves under a finger.
    static let full = CAFrameRateRange(minimum: 80, maximum: 120, preferred: 120)

    /// For what is small and slow, next to what may move at the full rate.
    /// Never a range such as 30...60: the display runs at one rate for all
    /// that is on it, and with no rate in both that range and `full` it
    /// drops everything to 40. An exact divisor of 120 leaves the display
    /// at 120 and ticks on every second or fourth of its frames.
    static func exactly(_ rate: Float) -> CAFrameRateRange {
        CAFrameRateRange(minimum: rate, maximum: rate, preferred: rate)
    }
}

/// Holds the display at its full rate while a panel moves.
///
/// Core Animation lowers the frame rate as an animation slows, so a
/// panel's settle drops to 60 Hz for its last, slowest stretch, and a drag
/// runs at whatever rate the touches arrive. A panel is the largest thing
/// that moves in the app, under the finger: Apple's guidance for such
/// "high-impact" motion is to ask for 80–120 Hz while it lasts, and only
/// then. Each hold is released when its motion ends; with none, nothing
/// runs. Needs `CADisableMinimumFrameDurationOnPhone` (Info.plist).
@MainActor
final class FullFrameRate {
    static let shared = FullFrameRate()

    private var holds = 0
    private var link: CADisplayLink?

    func hold() {
        holds += 1
        guard link == nil else { return }
        let link = CADisplayLink(target: self, selector: #selector(frame))
        link.preferredFrameRateRange = .full
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    func release() {
        holds = max(0, holds - 1)
        guard holds == 0 else { return }
        link?.invalidate()
        link = nil
    }

    /// The link only asks for the rate; the frame's work is SwiftUI's.
    @objc private func frame(_ link: CADisplayLink) {}
}
