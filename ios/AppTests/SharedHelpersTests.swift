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

@Suite("Hex")
struct HexTests {
    @Test func twoLowercaseDigitsAByte() {
        #expect(Data([0, 0x0a, 0x7f, 0xff]).hex == "000a7fff")
        #expect(Data().hex.isEmpty)
    }
}
