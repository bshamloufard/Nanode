import XCTest

@MainActor
final class ThreadActivityTests: XCTestCase {
    private func launch(_ scene: String) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-demoScene", scene]
        app.launch()
        XCTAssertTrue(app.buttons["Threads"].waitForExistence(timeout: 8))
        return app
    }

    private func button(_ prefix: String, in app: XCUIApplication) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", prefix)).firstMatch
    }

    func testInspectAgentAfterFoldingGroup() {
        let app = launch("agents-done")
        let group = button("4 agents", in: app)
        XCTAssertTrue(group.waitForExistence(timeout: 5))
        XCTAssertTrue(group.label.contains("1 failed"))
        XCTAssertTrue(group.label.contains("1 interrupted"))
        let failed = button("Audit the webhooks module", in: app)
        XCTAssertFalse(failed.exists)
        group.tap()
        XCTAssertTrue(failed.waitForExistence(timeout: 3))
        failed.tap()
        XCTAssertTrue(app.navigationBars["Agent"].waitForExistence(timeout: 4))
        app.buttons["Assignment"].tap()
        XCTAssertTrue(app.staticTexts["Audit src/webhooks the same way."].waitForExistence(timeout: 3))
    }

    func testOpenStepAndKeepItThroughDisclosure() {
        let app = launch("node22")
        let group = button("3 steps", in: app)
        XCTAssertTrue(group.waitForExistence(timeout: 5))
        XCTAssertTrue(group.label.contains("1 running"))
        group.tap()
        let tools = button("Tools", in: app)
        XCTAssertTrue(tools.waitForExistence(timeout: 3))
        tools.tap()
        let step = button("Install dependencies", in: app)
        XCTAssertTrue(step.waitForExistence(timeout: 5))
        step.tap()
        let terminal = app.buttons["Open in terminal"]
        XCTAssertTrue(terminal.waitForExistence(timeout: 3))
        group.tap()
        XCTAssertTrue(terminal.waitForNonExistence(timeout: 3))
        group.tap()
        XCTAssertTrue(terminal.waitForExistence(timeout: 3))
        terminal.tap()
        XCTAssertTrue(app.buttons["Back to thread"].waitForExistence(timeout: 5))
    }

    func testActivityHistory() {
        let app = launch("activity-history")
        let activity = button("16 steps", in: app)
        let browser = button("Browser,", in: app)
        let failure = button("Run page script, failed", in: app)
        XCTAssertTrue(activity.waitForExistence(timeout: 5))
        XCTAssertTrue(activity.label.contains("1 failed"))
        XCTAssertFalse(browser.exists)
        XCTAssertFalse(app.staticTexts["Machine paused"].exists)
        capture("Overview")
        activity.tap()
        XCTAssertTrue(browser.waitForExistence(timeout: 4))
        XCTAssertTrue(browser.label.contains("1 failed"))
        XCTAssertFalse(failure.exists)
        capture("Categories")
        browser.tap()
        XCTAssertTrue(failure.waitForExistence(timeout: 4))
        failure.tap()
        XCTAssertTrue(app.staticTexts["The gallery is still loading."].waitForExistence(timeout: 4))
        capture("Attempt")
        let all = app.buttons["Show all 11 steps"]
        XCTAssertTrue(all.waitForExistence(timeout: 4))
        all.tap()
        XCTAssertTrue(button("Read page,", in: app).waitForExistence(timeout: 4))
        app.swipeDown()
        browser.tap()
        let notes = button("Progress,", in: app)
        XCTAssertTrue(notes.waitForExistence(timeout: 4))
        notes.tap()
        XCTAssertTrue(app.staticTexts["After step 2"].waitForExistence(timeout: 4))
        capture("Notes")
    }

    private func capture(_ name: String) {
        let image = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        image.name = name
        image.lifetime = .keepAlways
        add(image)
    }
}
