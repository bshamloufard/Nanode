import XCTest

/// How smoothly the panels move under the finger, measured on a phone.
///
/// Each iteration swipes the thread list open and closed several times over
/// a long thread (`-demoScene node22`), the way a person does: a drag at
/// finger speed that lets go while moving, so both the tracking and the
/// settle that follows are in the measurement.
///
/// `XCTHitchMetric` reports nothing on the simulator: run this on a device,
/// with an optimised build, since an unoptimised one spends its time in
/// SwiftUI's debug paths:
///
///     xcodebuild test -project Nanode.xcodeproj -scheme NanodeUITests \
///       -destination 'platform=iOS,id=<device id>' -skipPackagePluginValidation \
///       SWIFT_OPTIMIZATION_LEVEL=-O
final class SidebarSwipePerfTests: XCTestCase {
    @MainActor
    func testSidebarSwipe() {
        let app = XCUIApplication()
        app.launchArguments = ["-demoScene", "node22"]
        app.launch()
        // The demo settles: its rows land and its marks draw.
        _ = app.wait(for: .runningForeground, timeout: 10)
        sleep(2)

        let options = XCTMeasureOptions()
        options.iterationCount = 5
        measure(metrics: [XCTHitchMetric(application: app), XCTCPUMetric(application: app)], options: options) {
            for _ in 0..<4 { swipeSidebar(in: app) }
        }
    }

    /// Open the thread list with a rightward drag from the middle of the
    /// screen, then close it with a leftward drag over the main panel.
    @MainActor
    private func swipeSidebar(in app: XCUIApplication) {
        let window = app.windows.firstMatch
        func point(_ x: CGFloat, _ y: CGFloat) -> XCUICoordinate {
            window.coordinate(withNormalizedOffset: CGVector(dx: x, dy: y))
        }
        // About 900 pt/s: a brisk but ordinary swipe, released mid-flight.
        point(0.2, 0.55).press(forDuration: 0.05, thenDragTo: point(0.75, 0.55),
                               withVelocity: XCUIGestureVelocity(900), thenHoldForDuration: 0)
        usleep(700_000)
        point(0.92, 0.55).press(forDuration: 0.05, thenDragTo: point(0.35, 0.55),
                                withVelocity: XCUIGestureVelocity(900), thenHoldForDuration: 0)
        usleep(700_000)
    }
}
