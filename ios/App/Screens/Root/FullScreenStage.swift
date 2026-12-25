import SwiftUI

/// Lays its content out over the whole screen and hands it the screen's
/// safe-area insets as plain numbers, for panels that move.
///
/// SwiftUI works out a view's safe area from where the view is on screen.
/// A panel that slides or scales away from the screen's edges therefore
/// loses its insets mid-gesture: its surface and its content jump under
/// the status bar and the home indicator, or are cut off short of them.
/// Here the stage ignores the container's safe area once, and each panel
/// takes the insets back with `safeAreaPadding(insets)` *inside* its
/// transform, so they travel with it. The keyboard's safe area is left to
/// the system: the stage ends at the keyboard's top, and says how much of
/// the screen the keyboard took (`keyboard`, zero when it is down), so a
/// panel can square the corners that rest there, or lay itself out under
/// the keyboard and know where its top is.
struct FullScreenStage<Content: View>: View {
    @ViewBuilder var content: (_ size: CGSize, _ insets: EdgeInsets, _ keyboard: CGFloat) -> Content
    @State private var insets = EdgeInsets()
    @State private var fullHeight: CGFloat = 0

    var body: some View {
        GeometryReader { geo in
            content(geo.size, insets, max(0, fullHeight - geo.size.height))
        }
        .ignoresSafeArea(.container)
        .background {
            // Measures the container's insets alone: past the keyboard,
            // whose inset would otherwise be counted in. A background
            // keeps to the safe area, so with those insets its height
            // is the whole screen's.
            Color.clear
                .onGeometryChange(for: EdgeInsets.self) {
                    $0.safeAreaInsets
                } action: {
                    insets = $0
                }
                .onGeometryChange(for: CGFloat.self) {
                    $0.size.height + $0.safeAreaInsets.top + $0.safeAreaInsets.bottom
                } action: {
                    fullHeight = $0
                }
                .ignoresSafeArea(.keyboard)
        }
    }
}
