import CryptoKit
import Foundation
import NanodeProto
import Testing

struct LiveSealTests {
    private let key = SymmetricKey(data: Data(repeating: 7, count: 32))

    /// Sealed by the control plane's `news::seal` with this key.
    private let sealed = Data(base64Encoded: "/JSvJBzvCulZzqgHwiiXpuf2r5hBZBjIQRbOxPMVjWHmY8oE8h7EegwFLqjbvfToK4t8//Nx37wVocSVCI8Jemf1Qz84JxUrLIRn55XUkxzfQfSs2oMyD3fU")!

    @Test func thePhoneOpensWhatTheControlPlaneSealed() throws {
        let news = try #require(LiveSeal.open(sealed, with: key))
        #expect(news.n == 12 && news.more == 1 && news.threads.isEmpty)
    }

    @Test func anotherKeyOrAChangedByteOpensNothing() {
        #expect(LiveSeal.open(sealed, with: SymmetricKey(data: Data(repeating: 8, count: 32))) == nil)
        var changed = sealed
        changed[20] ^= 1
        #expect(LiveSeal.open(changed, with: key) == nil)
        #expect(LiveSeal.open(Data(), with: key) == nil)
    }
}
