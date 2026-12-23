import XCTest

@MainActor
final class SidebarGestureTests: XCTestCase {
    private func launch(scene: String = "node22") -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-demoScene", scene]
        app.launch()
        XCTAssertTrue(app.buttons["Threads"].waitForExistence(timeout: 6))
        return app
    }

    private func capture(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    func testSwipeFromContentAndBack() {
        let app = launch()
        let left = app.coordinate(withNormalizedOffset: CGVector(dx: 0.10, dy: 0.58))
        let right = app.coordinate(withNormalizedOffset: CGVector(dx: 0.90, dy: 0.58))
        left.press(forDuration: 0.1, thenDragTo: right, withVelocity: 170, thenHoldForDuration: 0.15)
        XCTAssertTrue(app.buttons["Home"].waitForExistence(timeout: 3))
        XCTAssertTrue(app.textFields["Search threads"].exists)
        capture("Sidebar")
        right.press(forDuration: 0.1, thenDragTo: left, withVelocity: 170, thenHoldForDuration: 0.15)
        XCTAssertTrue(app.buttons["Threads"].waitForExistence(timeout: 3))
        XCTAssertFalse(app.buttons["Home"].exists)
    }

    func testShortcutsAndHome() {
        let app = launch()
        app.buttons["Threads"].tap()
        let home = app.buttons["Home"]
        let more = app.buttons["More"]
        XCTAssertTrue(home.waitForExistence(timeout: 3))
        XCTAssertTrue(more.exists)
        XCTAssertFalse(more.isEnabled)
        XCTAssertLessThan(home.frame.maxY, more.frame.midY)
        XCTAssertFalse(app.buttons["GitHub"].exists)
        XCTAssertFalse(app.buttons["Dot"].exists)
        home.tap()
        XCTAssertTrue(app.staticTexts["What should the agent work on?"].waitForExistence(timeout: 4))
        XCTAssertFalse(app.buttons["Home"].exists)
    }

    func testPinAndUnpin() {
        let app = launch()
        app.buttons["Threads"].tap()
        let stripe = app.buttons["thread.stripe"]
        let existingPin = app.buttons["thread.ratelimit"]
        XCTAssertTrue(stripe.waitForExistence(timeout: 3))
        XCTAssertLessThan(existingPin.frame.midY, stripe.frame.midY)
        XCTAssertLessThan(stripe.frame.midY, app.buttons["thread.node22"].frame.midY)
        stripe.press(forDuration: 0.8)
        app.buttons["Pin"].tap()
        XCTAssertLessThan(stripe.frame.midY, existingPin.frame.midY)
        app.buttons["Close threads"].tap()
        app.buttons["Threads"].tap()
        stripe.press(forDuration: 0.8)
        app.buttons["Unpin"].tap()
        XCTAssertLessThan(existingPin.frame.midY, stripe.frame.midY)
        XCTAssertLessThan(stripe.frame.midY, app.buttons["thread.nightly"].frame.midY)
    }

    func testShortDragsReturnToRest() {
        let app = launch()
        let menu = app.buttons["Threads"]
        let left = app.coordinate(withNormalizedOffset: CGVector(dx: 0.30, dy: 0.56))
        let right = app.coordinate(withNormalizedOffset: CGVector(dx: 0.46, dy: 0.56))
        left.press(forDuration: 0.1, thenDragTo: right, withVelocity: 150, thenHoldForDuration: 0.3)
        XCTAssertTrue(menu.waitForExistence(timeout: 3))
        menu.tap()
        let create = app.buttons["New thread"]
        XCTAssertTrue(create.waitForExistence(timeout: 3))
        right.press(forDuration: 0.1, thenDragTo: left, withVelocity: 150, thenHoldForDuration: 0.3)
        XCTAssertTrue(create.waitForExistence(timeout: 3))
        create.tap()
        XCTAssertTrue(app.staticTexts["What should the agent work on?"].waitForExistence(timeout: 4))
    }

    func testVerticalScrollSurvivesClosing() {
        let app = launch()
        let menu = app.buttons["Threads"]
        menu.tap()
        let row = app.buttons["thread.receipts"]
        XCTAssertTrue(row.waitForExistence(timeout: 3))
        let oldY = row.frame.midY
        let start = app.coordinate(withNormalizedOffset: CGVector(dx: 0.45, dy: 0.67))
        let end = app.coordinate(withNormalizedOffset: CGVector(dx: 0.45, dy: 0.42))
        // Allow the button to highlight before the vertical drag begins.
        start.press(forDuration: 0.23, thenDragTo: end, withVelocity: 400, thenHoldForDuration: 0.2)
        let newY = row.frame.midY
        XCTAssertLessThan(newY, oldY - 50)
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.96, dy: 0.45)).tap()
        XCTAssertTrue(menu.waitForExistence(timeout: 3))
        menu.tap()
        XCTAssertTrue(row.waitForExistence(timeout: 3))
        XCTAssertEqual(row.frame.midY, newY, accuracy: 4)
        row.tap()
        XCTAssertTrue(app.staticTexts["Dark mode for receipts"].waitForExistence(timeout: 4))
    }

    func testFooterAndSearch() {
        let app = launch()
        let menu = app.buttons["Threads"]
        menu.tap()
        let account = app.buttons["Account and settings"]
        let search = app.textFields["Search threads"]
        let create = app.buttons["New thread"]
        XCTAssertTrue(account.waitForExistence(timeout: 3))
        XCTAssertLessThan(account.frame.maxX, search.frame.minX)
        XCTAssertLessThan(search.frame.maxX, create.frame.minX)
        XCTAssertEqual(account.frame.midY, search.frame.midY, accuracy: 1)
        XCTAssertEqual(create.frame.midY, search.frame.midY, accuracy: 1)
        XCTAssertGreaterThan(search.frame.width, app.frame.width * 0.48)
        search.tap()
        search.typeText("stripe")
        capture("Search")
        XCTAssertFalse(app.buttons["Home"].exists)
        XCTAssertFalse(app.buttons["More"].exists)
        XCTAssertFalse(app.buttons["thread.receipts"].exists)
        app.buttons["thread.stripe"].tap()
        XCTAssertTrue(app.staticTexts["Stripe webhook retries"].waitForExistence(timeout: 4))
        XCTAssertFalse(app.keyboards.firstMatch.exists)
        menu.tap()
        XCTAssertTrue(app.buttons["thread.receipts"].waitForExistence(timeout: 3))
        create.tap()
        XCTAssertTrue(app.staticTexts["What should the agent work on?"].waitForExistence(timeout: 4))
        menu.tap()
        account.tap()
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 4))
    }

    func testRowMenuAndGitHub() {
        let app = launch()
        app.buttons["Threads"].tap()
        let stripe = app.buttons["thread.stripe"]
        XCTAssertTrue(stripe.waitForExistence(timeout: 3))
        stripe.press(forDuration: 0.8)
        XCTAssertTrue(app.buttons["Archive"].waitForExistence(timeout: 3))
        app.buttons["Delete…"].tap()
        let confirmation = app.alerts["Delete this thread?"]
        XCTAssertTrue(confirmation.waitForExistence(timeout: 3))
        confirmation.buttons["Cancel"].tap()
        XCTAssertTrue(stripe.exists)
        app.buttons["Account and settings"].tap()
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 4))
        app.buttons["settings.github"].tap()
        XCTAssertTrue(app.navigationBars["GitHub"].waitForExistence(timeout: 4))
    }

    func testComposerDraftSurvivesSidebar() {
        let app = launch()
        let composer = app.textViews["Steer the agent"]
        composer.tap()
        composer.typeText("Keep this draft")
        app.swipeRight()
        XCTAssertTrue(app.buttons["New thread"].waitForExistence(timeout: 3))
        XCTAssertFalse(app.keyboards.firstMatch.exists)
        app.swipeLeft()
        XCTAssertTrue(composer.waitForExistence(timeout: 3))
        XCTAssertEqual(composer.value as? String, "Keep this draft")
    }

    func testMachineKeepsOppositeSwipe() {
        let app = launch()
        app.swipeLeft()
        XCTAssertTrue(app.buttons["Back to thread"].waitForExistence(timeout: 4))
        app.swipeRight()
        XCTAssertTrue(app.buttons["Threads"].waitForExistence(timeout: 4))
        XCTAssertFalse(app.buttons["New thread"].exists)
    }

    /// Whatever the run did, and whatever was open the last time.
    func testTheMachineAlwaysOpensAtItsScreen() {
        let app = launch(scene: "done")
        app.swipeLeft()
        let screen = row("Screen", in: app), changes = row("Changes", in: app)
        XCTAssertTrue(screen.waitForExistence(timeout: 4))
        XCTAssertTrue(screen.isSelected)
        changes.tap()
        XCTAssertTrue(changes.isSelected)
        app.swipeRight()
        XCTAssertTrue(app.buttons["Threads"].waitForExistence(timeout: 4))
        XCTAssertTrue(wait(until: { app.buttons["Threads"].isHittable }))
        app.swipeLeft()
        XCTAssertTrue(screen.waitForExistence(timeout: 4))
        XCTAssertTrue(screen.isSelected)
    }

    func testAPulledRowOpensAndGoesOnToTheWholePage() {
        let app = launch(scene: "done")
        app.swipeLeft()
        let files = row("Files", in: app), power = row("Power and cost", in: app)
        XCTAssertTrue(files.waitForExistence(timeout: 4))
        // As far as the gap is high, and then on.
        pull(power, by: -0.38 * app.frame.height)
        XCTAssertTrue(power.isSelected)
        XCTAssertTrue(files.isHittable)
        pull(power, by: -500)
        XCTAssertFalse(files.isHittable)
        power.tap()
        XCTAssertTrue(files.waitForExistence(timeout: 2) && files.isHittable)
    }

    func testControlIsTakenOnlyAfterItsWarningAndASwipeNeverLeavesIt() {
        let app = launch(scene: "working")
        app.swipeLeft()
        let take = app.buttons["Take control"]
        XCTAssertTrue(take.waitForExistence(timeout: 4))
        take.tap()
        XCTAssertTrue(app.staticTexts["The agent still sees this machine"].waitForExistence(timeout: 2))
        XCTAssertFalse(app.buttons["Hand back"].exists)
        app.buttons["Not now"].tap()
        XCTAssertTrue(row("Files", in: app).waitForExistence(timeout: 2))
        take.tap()
        XCTAssertTrue(app.buttons["Not now"].waitForExistence(timeout: 2))
        XCTAssertTrue(wait(until: { take.tap(); return app.buttons["Hand back"].waitForExistence(timeout: 2) }))
        app.swipeRight()
        XCTAssertTrue(app.buttons["Hand back"].isHittable)
        app.buttons["Hand back"].tap()
        XCTAssertTrue(row("Files", in: app).waitForExistence(timeout: 4))
        app.swipeRight()
        XCTAssertTrue(app.buttons["Threads"].waitForExistence(timeout: 4))
    }

    private func row(_ name: String, in app: XCUIApplication) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", name)).firstMatch
    }

    private func pull(_ row: XCUIElement, by distance: CGFloat) {
        let from = row.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5))
        from.press(forDuration: 0.02, thenDragTo: from.withOffset(CGVector(dx: 0, dy: distance)),
                   withVelocity: .fast, thenHoldForDuration: 0.2)
    }

    private func wait(until isDone: () -> Bool) -> Bool {
        let deadline = Date.now.addingTimeInterval(6)
        while Date.now < deadline { if isDone() { return true } }
        return false
    }
}
