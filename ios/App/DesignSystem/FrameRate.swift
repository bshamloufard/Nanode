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
