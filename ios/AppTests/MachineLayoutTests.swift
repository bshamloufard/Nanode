import CoreGraphics
import Testing

/// Where the machine stands on its page, on the phones the app runs on.
struct MachineLayoutTests {
    /// The safe areas of a small, an ordinary and a large phone.
    private static let pages = [CGSize(width: 375, height: 647), CGSize(width: 402, height: 778), CGSize(width: 440, height: 860)]
    private static let header: CGFloat = Layout.edgeVertical + Layout.tapTarget

    private func layout(_ page: CGSize, keyboard: CGFloat = 0) -> MachineLayout {
        MachineLayout(size: page, keyboard: keyboard, keyboardRoom: 302, words: 52)
    }

    /// The page's share a pose takes: the box round all of it.
    private func box(_ pose: SlabPose) -> CGRect {
        let w = pose.size.width, h = pose.size.height
        let half = pose.turned([0, 0, pose.depth / 2])
        let face = [CGPoint.zero, CGPoint(x: w, y: 0), CGPoint(x: 0, y: h), CGPoint(x: w, y: h)].map {
            $0.applying(pose.placement)
        }
        // The back is a thickness behind it.
        let corners = face + face.map { CGPoint(x: $0.x - 2 * half.x, y: $0.y - 2 * half.y) }
        let xs = corners.map(\.x), ys = corners.map(\.y)
        return CGRect(x: xs.min()!, y: ys.min()!, width: xs.max()! - xs.min()!, height: ys.max()! - ys.min()!)
    }

    @Test(arguments: pages, [MachineStance.asleep, .whole, .near, .hands])
    func itStaysBetweenTheHeaderAndTheBar(page: CGSize, stance: MachineStance) {
        let layout = layout(page)
        let box = box(layout.pose(stance))
        #expect(box.minX >= -0.01 && box.maxX <= page.width + 0.01)
        #expect(box.minY >= Self.header)
        #expect(box.maxY <= layout.bar)
    }

    @Test(arguments: pages)
    func theKeyboardLeavesTheScreenWhole(page: CGSize) {
        let layout = layout(page, keyboard: 302)
        #expect(box(layout.pose(.hands)).maxY <= layout.bar)
    }

    @Test(arguments: pages)
    func theTrackpadIsUnderTheScreen(page: CGSize) {
        let layout = layout(page)
        let screen = box(layout.pose(.hands)), pad = layout.pad
        #expect(pad.minY >= screen.maxY && pad.maxY <= layout.bar)
        #expect(pad.height > 100)
    }
}
