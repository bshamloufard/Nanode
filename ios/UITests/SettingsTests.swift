import XCTest

/// Settings stand on glass: their pages, what is typed on them, and signing in.
@MainActor
final class SettingsTests: XCTestCase {
    private func launch(_ scene: String) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-demoScene", scene]
        app.launch()
        return app
    }

    private func bar(_ app: XCUIApplication, _ title: String) -> XCUIElement { app.navigationBars[title] }

    private func pull(_ app: XCUIApplication) {
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.3)).press(
            forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.85)))
    }

    func testAPageAndBack() {
        let app = launch("settings")
        XCTAssertTrue(bar(app, "Settings").waitForExistence(timeout: 10))
        app.buttons["settings.github"].tap()
        XCTAssertTrue(bar(app, "GitHub").waitForExistence(timeout: 3))
        app.buttons["Back"].tap()
        XCTAssertTrue(bar(app, "Settings").waitForExistence(timeout: 3))

        app.buttons["settings.github"].tap()
        XCTAssertTrue(bar(app, "GitHub").waitForExistence(timeout: 3))
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.01, dy: 0.5)).press(
            forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.6, dy: 0.5)))
        XCTAssertTrue(bar(app, "Settings").waitForExistence(timeout: 3))

        pull(app)
        XCTAssertTrue(bar(app, "Settings").waitForNonExistence(timeout: 3))
    }

    func testAPullForNewsStays() {
        let app = launch("github")
        XCTAssertTrue(bar(app, "GitHub").waitForExistence(timeout: 10))
        pull(app)
        XCTAssertFalse(bar(app, "GitHub").waitForNonExistence(timeout: 2))
    }

    func testAKeyIsHeldWhileItIsSent() {
        let app = launch("openai")
        let add = app.buttons["Add an API key"]
        XCTAssertTrue(add.waitForExistence(timeout: 10))
        add.tap()
        let field = app.secureTextFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 3))
        field.tap()
        field.typeText("short")
        app.buttons["Connect"].tap()
        pull(app)
        // Refused, and still there to be put right.
        let refusal = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "didn't accept that key")).firstMatch
        XCTAssertTrue(refusal.waitForExistence(timeout: 5))
        XCTAssertTrue(field.exists)

        // Taken, only what it was typed on goes.
        field.tap()
        field.typeText("sk-proj-0123456789abcdefghij")
        app.buttons["Connect"].tap()
        XCTAssertTrue(field.waitForNonExistence(timeout: 8))
        XCTAssertTrue(bar(app, "OpenAI").exists)
    }

    func testSigningOutAndIn() {
        let app = launch("settings")
        XCTAssertTrue(bar(app, "Settings").waitForExistence(timeout: 10))
        app.swipeUp()
        app.buttons["Sign out"].firstMatch.tap()
        let asked = app.sheets.buttons["Sign out"].exists ? app.sheets.buttons["Sign out"] : app.buttons.matching(identifier: "Sign out").element(boundBy: 1)
        XCTAssertTrue(asked.waitForExistence(timeout: 3))
        asked.tap()
        let password = app.secureTextFields.firstMatch
        XCTAssertTrue(password.waitForExistence(timeout: 5))
        password.tap()
        password.typeText("anything")
        app.buttons["Sign in"].firstMatch.tap()
        XCTAssertTrue(password.waitForNonExistence(timeout: 5))
    }
}
