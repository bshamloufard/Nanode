import XCTest

/// The app on its made-up data, and how a test takes hold of it.
@MainActor
extension XCTestCase {
    /// The app at `scene`; the first thing that fails ends the test.
    func launch(_ scene: String, _ arguments: [String] = []) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-demoScene", scene] + arguments
        app.launch()
        return app
    }

    func waitToTap(_ element: XCUIElement, timeout: TimeInterval = 5) {
        let there = XCTNSPredicateExpectation(predicate: NSPredicate(format: "isHittable == true"), object: element)
        XCTAssertEqual(XCTWaiter.wait(for: [there], timeout: timeout), .completed, "\(element) cannot be tapped")
        element.tap()
    }
}

@MainActor
extension XCUIApplication {
    func button(startsWith words: String) -> XCUIElement {
        buttons.matching(NSPredicate(format: "label BEGINSWITH %@", words)).firstMatch
    }

    func button(containing words: String) -> XCUIElement {
        buttons.matching(NSPredicate(format: "label CONTAINS %@", words)).firstMatch
    }

    func text(startsWith words: String) -> XCUIElement {
        staticTexts.matching(NSPredicate(format: "label BEGINSWITH %@", words)).firstMatch
    }
}
