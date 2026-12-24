import XCTest

/// The Dynamic Island, with the debug build's sample thread. Worth running
/// on a phone: the simulator lets a widget do what iOS does not
/// (docs/decisions/0036).
@MainActor
final class LiveActivityTests: XCTestCase {
    private let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")

    /// Goes to the Home Screen with a thread on one long step, whose same
    /// news comes every `seconds`.
    private func leave(newsEvery seconds: Int) {
        continueAfterFailure = false
        // A stopped app leaves its activity up.
        addTeardownBlock { @MainActor in self.launch([]) }
        launch(["-liveActivity", "steady", "-liveActivityEvery", "\(seconds)"])
        XCUIDevice.shared.press(.home)
        sleep(2)
    }

    private func launch(_ arguments: [String]) {
        let app = XCUIApplication()
        app.launchArguments = ["-demoScene", "new"] + arguments
        app.launch()
        // An app may put an activity up only while it is on screen.
        XCTAssertTrue(app.staticTexts["What should the agent work on?"].waitForExistence(timeout: 10))
        sleep(1)
    }

    /// Whether the open island says `words`. On a phone (iOS 27.3) an update
    /// closes the island a test has opened, and a tap on Stop makes one: it
    /// is opened again.
    private func islandSays(_ words: String) -> Bool {
        sleep(1)
        if !springboard.staticTexts["Fix the promo code total"].exists {
            springboard.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.035)).press(forDuration: 1.2)
        }
        return springboard.staticTexts[words].waitForExistence(timeout: 3)
    }

    func testStopAsksFirst() {
        // No news meanwhile: it could close the island under the test.
        leave(newsEvery: 600)
        XCTAssertTrue(islandSays("Running the tests"))
        springboard.buttons["Stop"].tap()
        XCTAssertTrue(islandSays("Stop the agent?"))
        springboard.buttons["Keep going"].tap()
        XCTAssertTrue(islandSays("Running the tests"))
    }

    /// iOS lets nothing move between two updates, so the same news sent
    /// again has to move the mark.
    func testTheMarkMovesWhileNothingChanges() {
        leave(newsEvery: 5)
        let mark = springboard.descendants(matching: .any)["Testing"].firstMatch
        XCTAssertTrue(mark.waitForExistence(timeout: 3))
        for _ in 1...4 {
            // Each move is waited for: two of them bring the mark back to
            // where it was.
            let last = mark.screenshot().pngRepresentation, deadline = Date.now + 12
            while mark.screenshot().pngRepresentation == last {
                guard Date.now < deadline else { return XCTFail("The mark stood still") }
            }
            sleep(2)
        }
    }
}
