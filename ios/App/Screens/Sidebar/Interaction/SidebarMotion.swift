import Foundation

/// One unit of travel opens the sidebar. Only the list can move beyond that point.
struct SidebarMotion {
    private(set) var position: CGFloat = 0
    private(set) var target: CGFloat = 0
    private(set) var isDragging = false
    private var velocity: CGFloat = 0
    private var origin: CGFloat = 0
    private var spring: Spring?
    private var list = Fade()
    private var tools = Fade()

    var progress: CGFloat { min(1, max(0, position)) }
    var listOpacity: CGFloat { list.value }
    var toolsOpacity: CGFloat { tools.value }
    var needsFrames: Bool { spring != nil || list.isRunning || tools.isRunning }
    var isOpen: Bool { target == 1 && spring == nil && !isDragging }

    func horizontalOffset(width: CGFloat) -> CGFloat {
        // At the first visible frame the labels sit ~160px left of rest on a 664px recording.
        (position - 1) * width * 0.375
    }

    static func travel(width: CGFloat) -> CGFloat { width * 0.70 }

    mutating func begin() {
        spring = nil
        isDragging = true
        // Invert the rubber-band mapping if a settling overshoot is caught.
        let excess = max(0, position - 1)
        origin = progress + excess / max(0.01, 1 - 2.4 * excess)
        velocity = 0
        if position >= 1 || target == 1 { tools.set(false, duration: 0.13) }
    }

    mutating func drag(translation: CGFloat, width: CGFloat) {
        guard isDragging, width > 0 else { return }
        let raw = origin + translation / Self.travel(width: width)
        let excess = max(0, raw - 1)
        position = min(1, max(0, raw)) + excess / (1 + 2.4 * excess)
        updateVisibility()
    }

    mutating func end(velocityX: CGFloat, width: CGFloat, cancelled: Bool) {
        let v = velocityX / max(1, Self.travel(width: width))
        let projected = position + 0.19 * v
        let open = cancelled ? target == 1 : projected >= 0.5
        settle(open: open, initialVelocity: cancelled ? 0 : v)
    }

    mutating func settle(open: Bool, initialVelocity: CGFloat? = nil, animated: Bool = true) {
        let destination: CGFloat = open ? 1 : 0
        isDragging = false
        target = destination
        if !animated {
            spring = nil
            position = destination
            velocity = 0
            list = Fade(visible: open)
            tools = Fade(visible: open)
            return
        }

        velocity = min(7, max(-7, initialVelocity ?? velocity))
        spring = Spring(start: position, velocity: velocity, destination: destination)
        if !open { tools.set(false, duration: 0.13) }
        updateVisibility()
    }

    mutating func advance(by seconds: TimeInterval) {
        if var s = spring {
            s.time += seconds
            let state = s.sample()
            position = max(0, state.position)
            velocity = state.velocity
            if (abs(position - target) < 0.001 && abs(velocity) < 0.03) || s.time >= 0.55 {
                position = target
                velocity = 0
                spring = nil
            } else {
                spring = s
            }
            updateVisibility()
        }
        list.advance(by: seconds)
        tools.advance(by: seconds)
    }

    private mutating func updateVisibility() {
        // The fade is timed, even if a very slow drag stops just beyond the threshold.
        if progress >= 0.35 {
            if !list.visible {
                list.set(true, duration: 0.25)
                if isDragging || target == 1 { tools.set(true, duration: 0.25) }
            } else if !isDragging && target == 1 {
                tools.set(true, duration: 0.20)
            }
        } else if progress < 0.345 {
            list.set(false, duration: 0.20)
            tools.set(false, duration: 0.13)
        }
    }

    /// Analytic critically damped spring. A new drag can pick it up between any two frames.
    private struct Spring {
        let start: CGFloat
        let velocity: CGFloat
        let destination: CGFloat
        var time: TimeInterval = 0

        func sample() -> (position: CGFloat, velocity: CGFloat) {
            let rate: CGFloat = 23.5
            let t = CGFloat(time)
            let decay = exp(-rate * t)
            let delta = start - destination
            let b = velocity + rate * delta
            let remaining = (delta + b * t) * decay
            return (destination + remaining, b * decay - rate * remaining)
        }
    }

    private struct Fade {
        var visible: Bool
        var value: CGFloat
        private var from: CGFloat = 0
        private var duration: TimeInterval = 0
        private var elapsed: TimeInterval = 0
        var isRunning: Bool { elapsed < duration }

        init(visible: Bool = false) {
            self.visible = visible
            value = visible ? 1 : 0
        }

        mutating func set(_ flag: Bool, duration: TimeInterval) {
            guard visible != flag else { return }
            visible = flag
            from = value
            elapsed = 0
            self.duration = duration
        }

        mutating func advance(by dt: TimeInterval) {
            guard isRunning else { return }
            elapsed = min(elapsed + dt, duration)
            let t = CGFloat(elapsed / duration)
            let eased = t * t * (3 - 2 * t)
            value = from + ((visible ? 1 : 0) - from) * eased
        }
    }
}
