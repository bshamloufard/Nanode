import Foundation
import Testing

@Suite struct LiveLinkTests {
    private let thread = "5c1f0b0a-64c1-4a0e-9a55-0d6f0a7c1e01", other = "5c1f0b0a-64c1-4a0e-9a55-0d6f0a7c1e02"

    @Test func everyPlaceComesBackFromItsURL() {
        for place: LiveLink.Place in [.thread, .reply, .artifact(other)] {
            let link = LiveLink(threadID: thread, place: place)
            #expect(LiveLink(link.url) == link)
        }
    }

    @Test(arguments: [
        "https://thread/5c1f0b0a-64c1-4a0e-9a55-0d6f0a7c1e01", "nanode://auth/5c1f0b0a-64c1-4a0e-9a55-0d6f0a7c1e01",
        "nanode://thread", "nanode://thread/promo", "nanode://thread/../../etc",
        "nanode://thread/5c1f0b0a-64c1-4a0e-9a55-0d6f0a7c1e01/artifact/x",
        "nanode://thread/5c1f0b0a-64c1-4a0e-9a55-0d6f0a7c1e01/delete",
    ])
    func nothingElseIsALink(url: String) throws { #expect(LiveLink(try #require(URL(string: url))) == nil) }
}
