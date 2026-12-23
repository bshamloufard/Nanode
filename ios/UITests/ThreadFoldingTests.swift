import XCTest

/// The thread told longer and shorter, and a question on its page.
@MainActor
final class ThreadFoldingTests: XCTestCase {
    private func launch(_ scene: String, _ arguments: [String] = []) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-demoScene", scene] + arguments
        app.launch()
        return app
    }

    private func button(_ app: XCUIApplication, startsWith words: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", words)).firstMatch
    }

    private func gone(_ element: XCUIElement) -> Bool {
        element.waitForNonExistence(timeout: 3)
    }

    /// Where it stands once it no longer moves.
    private func rest(_ element: XCUIElement) -> CGFloat {
        let deadline = Date.now.addingTimeInterval(5)
        var last = element.frame.minY
        while Date.now < deadline {
            RunLoop.current.run(until: .now + 0.2)
            let now = element.frame.minY
            if now == last { break }
            last = now
        }
        return last
    }

    func testASentenceOpensToItsStepsAndAStepToTheThingItself() {
        let app = launch("done")
        let sentence = button(app, startsWith: "Edited useCart.ts and CartSummary.tsx, checked")
        XCTAssertTrue(sentence.waitForExistence(timeout: 20))
        sentence.tap()
        let step = button(app, startsWith: "Edited useCart.ts, ")
        XCTAssertTrue(step.waitForExistence(timeout: 3))
        step.tap()
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "setTotal")).firstMatch.waitForExistence(timeout: 3))
        sentence.tap()
        XCTAssertTrue(gone(step))
    }

    func testDoneFoldsItsRunAndTheSentenceOpensIt() {
        let app = launch("done")
        let done = button(app, startsWith: "Done")
        XCTAssertTrue(done.waitForExistence(timeout: 20))
        let words = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH %@", "I'll reproduce")).firstMatch
        // What it changed is read once it is over, and comes in above it.
        XCTAssertTrue(button(app, startsWith: "2 files changed").waitForExistence(timeout: 5))
        let y = rest(done)
        done.tap()
        XCTAssertTrue(gone(words))
        XCTAssertLessThanOrEqual(rest(done), y + 1)
        let sentence = button(app, startsWith: "Edited useCart.ts and CartSummary.tsx, ran the tests")
        XCTAssertTrue(sentence.exists)
        sentence.tap()
        XCTAssertTrue(words.waitForExistence(timeout: 3))
    }

    func testAPinchTakesTheWholeThreadOneLengthFurther() {
        let app = launch("done")
        XCTAssertTrue(button(app, startsWith: "Done").waitForExistence(timeout: 20))
        let words = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH %@", "I'll reproduce")).firstMatch
        // The fingers go down inside the recording's picture: at the edges
        // of the page they would be on the header and the composer.
        let picture = app.descendants(matching: .any).matching(
            NSPredicate(format: "label BEGINSWITH %@", "Recording: WebKit")).firstMatch
        let sentence = button(app, startsWith: "Edited useCart.ts and CartSummary.tsx, ran the tests")
        picture.pinch(withScale: 0.4, velocity: -1.5)
        XCTAssertTrue(sentence.waitForExistence(timeout: 3))
        picture.pinch(withScale: 2.5, velocity: 1.5)
        XCTAssertTrue(gone(sentence))
        app.scrollViews.firstMatch.swipeDown()
        XCTAssertTrue(words.waitForExistence(timeout: 3))
        XCTAssertFalse(button(app, startsWith: "Checked types").exists)
        words.pinch(withScale: 2.5, velocity: 1.5)
        XCTAssertTrue(button(app, startsWith: "Checked types").waitForExistence(timeout: 3))
    }

    func testAQuestionIsAnsweredUnderItAndTheComposerComesBack() {
        let app = launch("decision")
        let approve = app.buttons["Approve"]
        XCTAssertTrue(approve.waitForExistence(timeout: 20))
        XCTAssertTrue(app.buttons["Deny"].exists)
        // Nor does VoiceOver find a Stop under them.
        XCTAssertFalse(app.buttons["Stop"].exists)
        app.buttons["Reply instead"].tap()
        XCTAssertTrue(gone(approve))
        XCTAssertTrue(app.buttons["Stop"].waitForExistence(timeout: 3))
        // The page pulls the keyboard down, and is at its end again after.
        let words = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH %@", "20 of 20")).firstMatch
        words.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).press(
            forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.98)))
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.6)).press(
            forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.2)))
        XCTAssertTrue(approve.waitForExistence(timeout: 5))
        // Under the open panel there is Stop, and nothing to approve with.
        let header = button(app, startsWith: "Retry the Safari")
        header.tap()
        XCTAssertTrue(gone(approve))
        XCTAssertTrue(app.buttons["Stop"].waitForExistence(timeout: 3))
        header.tap()
        XCTAssertTrue(approve.waitForExistence(timeout: 5))
        // Until its word has stood for half a second a tap does nothing.
        let ready = Date.now.addingTimeInterval(2)
        while Date.now < ready { RunLoop.current.run(until: .now + 0.1) }
        approve.tap()
        XCTAssertTrue(button(app, startsWith: "Approved").waitForExistence(timeout: 5))
        XCTAssertFalse(approve.exists)
    }

    func testTheHeaderTellsTheRunAndKeepsOneSortOfItInFocus() {
        let app = launch("done")
        // With all of it there, what it changed is far up the page.
        XCTAssertTrue(button(app, startsWith: "2 files changed").waitForExistence(timeout: 25))
        let header = button(app, startsWith: "Retry the Safari")
        header.tap()
        let changed = button(app, startsWith: "Changed, 2 files")
        XCTAssertTrue(changed.waitForExistence(timeout: 3))
        // A tap beside the panel closes it, and reaches nothing behind it.
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.76)).tap()
        XCTAssertTrue(gone(changed))
        XCTAssertTrue(button(app, startsWith: "2 files changed").exists)
        header.tap()
        XCTAssertTrue(changed.waitForExistence(timeout: 3))
        changed.tap()
        XCTAssertTrue(gone(changed))
        XCTAssertTrue(button(app, startsWith: "Edited useCart.ts, ").waitForExistence(timeout: 3))
        XCTAssertTrue(app.descendants(matching: .any).matching(
            NSPredicate(format: "label CONTAINS %@", "Showing what it changed")).firstMatch.exists)
        header.tap()
        app.buttons["Summary"].tap()
        XCTAssertTrue(app.buttons["Summary"].isSelected)
    }
}
