import Foundation
import Testing

@Suite("Launch arguments")
struct LaunchArgumentTests {
    private let arguments = ["Nanode", "-demoScene", "done", "-statusMarks"]

    @Test func aValueIsWhatFollowsItsName() {
        #expect(LaunchArgument.value("-demoScene", in: arguments) == "done")
        #expect(LaunchArgument.value("-statusMarks", in: arguments) == nil)
        #expect(LaunchArgument.value("-demoSheet", in: arguments) == nil)
        #expect(LaunchArgument.has("-statusMarks", in: arguments))
        #expect(!LaunchArgument.has("-demoSheet", in: arguments))
    }
}
