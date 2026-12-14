import XCTest

final class SidebarMotionTests: XCTestCase {
    private let width: CGFloat = 402

    func testDefocusPrecedesListAndFadesAreTimed() {
        var m = SidebarMotion()
        let travel = SidebarMotion.travel(width: width)
        m.begin()
        m.drag(translation: travel * 0.30, width: width)
        m.advance(by: 1)
        XCTAssertEqual(m.progress, 0.30, accuracy: 0.001)
        XCTAssertEqual(m.listOpacity, 0)
        m.drag(translation: travel * 0.36, width: width)
        XCTAssertEqual(m.horizontalOffset(width: 664), -159.36, accuracy: 0.01)
        m.advance(by: 0.125)
        XCTAssertEqual(m.listOpacity, 0.5, accuracy: 0.01)
        XCTAssertEqual(m.toolsOpacity, m.listOpacity)
        m.advance(by: 0.125)
        XCTAssertEqual(m.listOpacity, 1)
    }

    func testClosingHidesToolsBeforeList() {
        var m = SidebarMotion()
        m.settle(open: true, animated: false)
        m.begin()
        m.drag(translation: -20, width: width)
        m.advance(by: 0.15)
        XCTAssertEqual(m.toolsOpacity, 0)
        XCTAssertEqual(m.listOpacity, 1)
        m.drag(translation: -210, width: width)
        m.advance(by: 0.21)
        XCTAssertEqual(m.listOpacity, 0)
        m.end(velocityX: 0, width: width, cancelled: true)
        finish(&m)
        XCTAssertTrue(m.isOpen)
        XCTAssertEqual(m.toolsOpacity, 1)
    }

    func testFlickAndInterruptedSettle() {
        var m = SidebarMotion()
        m.begin()
        m.drag(translation: 40, width: width)
        m.end(velocityX: 1050, width: width, cancelled: false)
        XCTAssertEqual(m.target, 1)
        m.advance(by: 0.08)
        let current = m.position
        m.begin()
        m.drag(translation: 0, width: width)
        XCTAssertEqual(current, m.position)
        m.end(velocityX: -1050, width: width, cancelled: false)
        finish(&m)
        XCTAssertEqual(m.progress, 0)
        XCTAssertEqual(m.listOpacity, 0)
    }

    func testStretchOnlyAffectsListAndSpringIsFrameRateIndependent() {
        var m = SidebarMotion()
        m.begin()
        m.drag(translation: 350, width: width)
        XCTAssertGreaterThan(m.horizontalOffset(width: width), 0)
        XCTAssertEqual(m.progress, 1)
        m.end(velocityX: 0, width: width, cancelled: false)
        var faster = m
        for _ in 0..<12 { m.advance(by: 1.0 / 60) }
        for _ in 0..<24 { faster.advance(by: 1.0 / 120) }
        XCTAssertEqual(m.position, faster.position, accuracy: 0.00001)
        XCTAssertLessThan(m.horizontalOffset(width: width), 2)
        finish(&m)
        XCTAssertTrue(m.isOpen)
        XCTAssertEqual(m.horizontalOffset(width: width), 0)
    }

    private func finish(_ m: inout SidebarMotion) {
        for _ in 0..<60 { m.advance(by: 1.0 / 60) }
        XCTAssertFalse(m.needsFrames)
    }
}
