import SwiftUI

/// The pages of a sheet, which change places: the old one's words leave,
/// then the new one's come. A push would draw the two through each other.
struct PageSwap<ID: Hashable, Page: View>: View {
    /// Which page it is. It says no more than that: what else changes on a
    /// page does not turn it.
    let id: ID
    let page: Page

    init(_ id: ID, @ViewBuilder page: () -> Page) {
        self.id = id
        self.page = page()
    }

    var body: some View {
        ZStack { page.id(id).transition(.words) }.animation(Motion.swapIn, value: id)
    }
}
