import Foundation
import NanodeClient
import Testing

@Suite("Hex")
struct HexTests {
    @Test func twoLowercaseDigitsAByte() {
        #expect(Data([0, 0x0a, 0x7f, 0xff]).hex == "000a7fff")
        #expect(Data().hex.isEmpty)
    }
}
