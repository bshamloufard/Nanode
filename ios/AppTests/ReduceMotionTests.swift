import SwiftUI
import Testing

/// With Reduce Motion on nothing bounces, grows or slides. With it off
/// everything moves as it always did.
@MainActor
struct ReduceMotionTests {
    @Test func whatPopsOnlyEases() {
        #expect(Motion.pop(reduced: true) == .easeOut(duration: 0.2))
        #expect(Motion.pop(reduced: false) == .spring(duration: 0.5, bounce: 0.3))
    }
}
