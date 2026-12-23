import XCTest

/// What stands on the page behind it: something to choose from, a step, a
/// turn's changes, a message that is held.
@MainActor
final class GlassSheetTests: XCTestCase {
    private func launch(_ scene: String) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-demoScene", scene]
        app.launch()
        return app
    }

    private func button(_ app: XCUIApplication, startsWith words: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", words)).firstMatch
    }

    private func waitToTap(_ element: XCUIElement, timeout: TimeInterval = 5) {
        let there = XCTNSPredicateExpectation(predicate: NSPredicate(format: "isHittable == true"), object: element)
        XCTAssertEqual(XCTWaiter.wait(for: [there], timeout: timeout), .completed, "\(element) cannot be tapped")
        element.tap()
    }

    /// Goes on past where it lets go by `flick`.
    private func pull(_ app: XCUIApplication, from: CGFloat = 0.35, to: CGFloat, flick: Bool = false) {
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: from)).press(
            forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: to)),
            withVelocity: flick ? .fast : .slow, thenHoldForDuration: flick ? 0 : 0.3)
    }

    func testWhatIsChosenIsWhereItWorks() {
        let app = launch("new")
        let chosen = button(app, startsWith: "Repository: northwind/checkout-web")
        waitToTap(chosen, timeout: 10)
        waitToTap(app.buttons["infra"])
        XCTAssertTrue(app.staticTexts["Where should it work?"].waitForNonExistence(timeout: 3))
        XCTAssertTrue(button(app, startsWith: "Repository: northwind/infra").waitForExistence(timeout: 3))
    }

    func testTheRoomAboveIsTheWayOut() {
        let app = launch("new")
        waitToTap(button(app, startsWith: "Repository: "), timeout: 10)
        waitToTap(app.buttons["Close"])
        XCTAssertTrue(app.staticTexts["Where should it work?"].waitForNonExistence(timeout: 3))
        XCTAssertTrue(button(app, startsWith: "Repository: northwind/checkout-web").isHittable)
    }

    func testTheModelStaysOpenForItsEffort() {
        let app = launch("new")
        waitToTap(app.textViews.firstMatch, timeout: 10)
        waitToTap(button(app, startsWith: "Model: "))
        waitToTap(button(app, startsWith: "Effort"))
        waitToTap(button(app, startsWith: "Max"))
        // Back to the models by itself, with what was chosen.
        XCTAssertTrue(app.staticTexts["Model"].waitForExistence(timeout: 3))
        XCTAssertTrue(button(app, startsWith: "Effort, Max").waitForExistence(timeout: 3))
        waitToTap(app.buttons["Close"])
        XCTAssertTrue(button(app, startsWith: "Model: ").waitForExistence(timeout: 3))
        XCTAssertTrue(button(app, startsWith: "Model: ").label.hasSuffix("Max"))
    }

    func testAStepIsPulledDownToLeave() {
        let app = launch("node22")
        waitToTap(button(app, startsWith: "Edited vitest.config.ts"), timeout: 10)
        waitToTap(app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "exclude:")).firstMatch)
        let next = app.buttons["Next step"]
        XCTAssertTrue(next.waitForExistence(timeout: 3))
        // Let go too soon, it stays.
        pull(app, to: 0.45)
        XCTAssertTrue(next.waitForExistence(timeout: 3) && next.isHittable)
        next.tap()
        XCTAssertTrue(app.staticTexts["3 of 3"].waitForExistence(timeout: 3))
        pull(app, to: 0.8, flick: true)
        XCTAssertTrue(next.waitForNonExistence(timeout: 3))
        XCTAssertTrue(button(app, startsWith: "Edited vitest.config.ts").isHittable)
    }

    func testChangesOpenAtTheFileThatWasTapped() {
        let app = launch("long")
        waitToTap(button(app, startsWith: "src/receipt3.css"), timeout: 20)
        XCTAssertTrue(app.staticTexts["Changes"].waitForExistence(timeout: 5))
        pull(app, from: 0.7, to: 0.4)
        // Scrolled on, it is scrolled back before it is pulled away.
        pull(app, to: 0.6)
        XCTAssertTrue(app.staticTexts["Changes"].exists)
        app.buttons["Close"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Changes"].waitForNonExistence(timeout: 3))
    }

    func testAHeldMessageCanBeCopied() {
        let app = launch("node22")
        let message = app.staticTexts["Skip the flaky billing snapshot tests for now."]
        XCTAssertTrue(message.waitForExistence(timeout: 10))
        message.press(forDuration: 0.8)
        waitToTap(app.buttons["Copy"])
        XCTAssertTrue(app.buttons["Copy"].waitForNonExistence(timeout: 3))
        XCTAssertTrue(app.buttons["Stop"].isHittable)
    }
}
