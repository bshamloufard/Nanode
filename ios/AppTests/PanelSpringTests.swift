import Foundation
import Testing

@Suite("The sidebar's spring")
struct PanelSpringTests {
    private let width: CGFloat = 402

    @Test func defocusPrecedesListAndFadesAreTimed() {
        var m = PanelSpring()
        let travel = PanelSpring.travel(width: width)
        m.begin()
        m.drag(translation: travel * 0.30, width: width)
        m.advance(by: 1)
        #expect(abs(m.progress - 0.30) <= 0.001)
        #expect(m.listOpacity == 0)
        m.drag(translation: travel * 0.36, width: width)
        #expect(abs(m.horizontalOffset(width: 664) + 159.36) <= 0.01)
        m.advance(by: 0.125)
        #expect(abs(m.listOpacity - 0.5) <= 0.01)
        #expect(m.toolsOpacity == m.listOpacity)
        m.advance(by: 0.125)
        #expect(m.listOpacity == 1)
    }

    @Test func closingHidesToolsBeforeList() {
        var m = PanelSpring()
        m.settle(open: true, animated: false)
        m.begin()
        m.drag(translation: -20, width: width)
        m.advance(by: 0.15)
        #expect(m.toolsOpacity == 0)
        #expect(m.listOpacity == 1)
        m.drag(translation: -210, width: width)
        m.advance(by: 0.21)
        #expect(m.listOpacity == 0)
        m.end(velocityX: 0, width: width, cancelled: true)
        finish(&m)
        #expect(m.isOpen)
        #expect(m.toolsOpacity == 1)
    }

    @Test func flickAndInterruptedSettle() {
        var m = PanelSpring()
        m.begin()
        m.drag(translation: 40, width: width)
        m.end(velocityX: 1050, width: width, cancelled: false)
        #expect(m.target == 1)
        m.advance(by: 0.08)
        let current = m.position
        m.begin()
        m.drag(translation: 0, width: width)
        #expect(current == m.position)
        m.end(velocityX: -1050, width: width, cancelled: false)
        finish(&m)
        #expect(m.progress == 0)
        #expect(m.listOpacity == 0)
    }

    @Test func stretchOnlyAffectsListAndSpringIsFrameRateIndependent() {
        var m = PanelSpring()
        m.begin()
        m.drag(translation: 350, width: width)
        #expect(m.horizontalOffset(width: width) > 0)
        #expect(m.progress == 1)
        m.end(velocityX: 0, width: width, cancelled: false)
        var faster = m
        for _ in 0..<12 { m.advance(by: 1.0 / 60) }
        for _ in 0..<24 { faster.advance(by: 1.0 / 120) }
        #expect(abs(m.position - faster.position) <= 0.00001)
        #expect(m.horizontalOffset(width: width) < 2)
        finish(&m)
        #expect(m.isOpen)
        #expect(m.horizontalOffset(width: width) == 0)
    }

    private func finish(_ m: inout PanelSpring) {
        for _ in 0..<60 { m.advance(by: 1.0 / 60) }
        #expect(!m.needsFrames)
    }
}
