import SwiftUI

/// The machine's screen behind the rows, at the top of the page: the live
/// page or the demo's sample, through the camera. While it is off the last
/// picture of it stands there, dimmed, out of focus behind the glass.
struct MachineScreen: View {
    let view: MachineViewState
    let hands: MachineHands
    let motion: MachineMotion
    let isLit: Bool
    let isDriving: Bool
    /// Which way it is turned to fill the phone.
    let turned: ScreenTurn?
    let tap: (CGPoint) -> Void
    /// Two fingers zoom and one pans: not at rest, where a swipe leads back.
    let gestures: Bool
    let picture: UIImage?
    @Binding var pageState: LiveViewRemote.PageState

    var body: some View {
        @Bindable var hands = hands
        CameraStage(camera: $hands.camera, gestures: gestures, tap: tap, pointer: isDriving ? hands.pointer : nil) {
            ZStack {
                if !isLit, let picture { Image(uiImage: picture).resizable().accessibilityHidden(true) }
                content.opacity(isLit ? 1 : 0)
            }
        }
        .opacity(isLit ? (view.offline ? 0.5 : 1) : 0.42)
        .overlay {
            if view.phase == .asleep, picture == nil { Said("Its screen shows here while it's on.").transition(.words) }
        }
        .animation(Motion.tone, value: isLit)
        .modifier(ScreenPlace(motion: motion, clockwise: turned != .left))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(isLit ? "The machine's screen" : "The machine's screen is off")
    }

    @ViewBuilder private var content: some View {
        switch view.phase {
        case .showing(let page):
            LiveViewScreen(
                page: page, interactive: view.userInControl && pageState == .ready, remote: hands.remote,
                onState: { state in pageState = state }
            )
            .id(page.id)
            .onChange(of: page.id) { _, _ in pageState = .loading }
        case .sample: SampleMachineScreen()
        default: Color.clear
        }
    }
}

/// Which way the phone lies as the screen fills it.
enum ScreenTurn { case left, right }

/// In the gap; as wide as the phone while the user drives; and turned a
/// quarter as it fills the phone.
private struct ScreenPlace: ViewModifier {
    let motion: MachineMotion
    let clockwise: Bool

    func body(content: Content) -> some View {
        let rows = motion.rows, turn = rows.turn.value.unit
        let size = rows.screenSize(turned: turn)
        let top = rows.gap(under: .screen).lowerBound
        content
            .frame(width: size.width, height: size.height)
            .rotationEffect(.degrees(clockwise ? 90 : -90) * turn)
            .position(x: rows.size.width / 2, y: .mix(top + size.height / 2, rows.size.height / 2, turn))
    }
}
