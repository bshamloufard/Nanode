import SwiftUI
import UIKit

/// The user's hands on the machine: the camera its screen is seen through,
/// the pointer, and the keys. Everything goes to the page's own keyboard
/// and mouse (`LiveViewRemote`), and only while in control.
@MainActor @Observable
final class MachineHands {
    let remote = LiveViewRemote()

    var camera = ScreenCamera()
    /// The user's pointer, in desktop pixels.
    private(set) var pointer = CGPoint.zero
    /// The pointer has moved this visit: the trackpad's legend has gone.
    private(set) var hasMoved = false
    /// The left button is down: a hold on the trackpad.
    private(set) var buttonDown = false
    private(set) var latched: Set<LiveViewRemote.Key> = []
    var keyboardUp = false

    // MARK: The pointer

    /// The pointer starts in the middle of what the user sees.
    func start() {
        pointer = camera.centre
        remote.movePointer(to: pointer)
    }

    /// Puts the pointer on a desktop pixel: on the machine, and in the
    /// frame, which pans to keep it in sight.
    func place(pointerAt point: CGPoint) {
        pointer = ScreenCamera.clamped(point)
        remote.movePointer(to: pointer)
        camera.follow(pointer)
    }

    func slide(_ slide: CGSize) {
        hasMoved = true
        place(
            pointerAt: CGPoint(
                x: pointer.x + slide.width * camera.pointerGain, y: pointer.y + slide.height * camera.pointerGain))
    }

    /// The page follows the fingers, as on a laptop.
    func scroll(_ slide: CGSize) {
        remote.scroll(dx: -slide.width * camera.pointerGain, dy: -slide.height * camera.pointerGain)
    }

    func hold(_ down: Bool) {
        buttonDown = down
        remote.button(.left, down: down)
    }

    // MARK: Keys

    /// A modifier latches until the next key; any other key goes at once.
    func tap(_ key: LiveViewRemote.Key) {
        if key.isModifier {
            if latched.contains(key) { latched.remove(key) } else { latched.insert(key) }
        } else {
            remote.press(key, modifiers: takeLatched())
        }
    }

    /// Latched modifiers go with every arrow of a hold.
    func press(_ direction: ArrowKey.Direction) { remote.press(direction.key, modifiers: held) }
    func lifted() { latched = [] }

    func type(_ text: String) {
        let modifiers = takeLatched()
        // The machine types the character it is sent, whatever is held: a
        // latched shift asks for the capital.
        remote.type(
            modifiers.contains(.shift) ? text.prefix(1).uppercased() + text.dropFirst() : text, modifiers: modifiers)
    }

    /// The latched modifiers, in the order they are pressed.
    private var held: [LiveViewRemote.Key] {
        [LiveViewRemote.Key.ctrl, .alt, .shift].filter { latched.contains($0) }
    }

    private func takeLatched() -> [LiveViewRemote.Key] {
        defer { latched = [] }
        return held
    }

    /// Control was lost, the side left or the app went inactive: the
    /// keyboard goes, what was still queued is dropped, and a button held
    /// on the trackpad is released.
    func letGo() {
        keyboardUp = false
        latched = []
        remote.cancelTyping()
        if buttonDown { hold(false) }
    }

    /// Another visit has seen nothing of this one.
    func reset() {
        letGo()
        hasMoved = false
    }
}

// MARK: - The trackpad and the keys

/// A laptop's trackpad and its key row, under the screen.
struct HandsView: View {
    let hands: MachineHands
    let motion: MachineMotion
    let isDriving: Bool

    var body: some View {
        ZStack(alignment: .topLeading) {
            Trackpad(
                showsLegend: !hands.hasMoved,
                move: hands.slide,
                click: { hands.remote.click() },
                rightClick: { hands.remote.click(.right) },
                scroll: hands.scroll,
                hold: hands.hold
            )
            .modifier(PadPlace(motion: motion))
            .allowsHitTesting(isDriving && !hands.keyboardUp)
            .accessibilityHidden(!isDriving || hands.keyboardUp)
            keys
                .modifier(KeysPlace(motion: motion))
                .allowsHitTesting(isDriving)
                .accessibilityHidden(!isDriving)
        }
        .sensoryFeedback(.impact(weight: .light), trigger: isDriving) { _, now in now }
        .sensoryFeedback(.impact(weight: .light), trigger: hands.buttonDown) { _, down in down }
        .sensoryFeedback(.impact(weight: .light), trigger: hands.latched) { old, new in new.count > old.count }
    }

    private var keys: some View {
        KeyRow {
            ForEach(Self.row, id: \.key) { item in
                KeyCap(item.label, spoken: item.spoken, latched: hands.latched.contains(item.key)) {
                    hands.tap(item.key)
                }
            }
            KeyCap(systemImage: "return", spoken: "Return") { hands.tap(.enter) }
            ArrowKey(press: hands.press, lifted: hands.lifted)
        }
        // What the keyboard types goes straight to the machine: there is
        // no field to see it in twice.
        .background {
            @Bindable var hands = hands
            KeyInput(
                isActive: $hands.keyboardUp, insert: hands.type, backspace: { hands.tap(.backspace) },
                enter: { hands.tap(.enter) }
            )
            .frame(width: 1, height: 1)
        }
    }

    /// The key row, before Return and the arrow key.
    private static let row: [(key: LiveViewRemote.Key, label: String, spoken: String)] = [
        (.escape, "esc", "Escape"), (.tab, "tab", "Tab"), (.ctrl, "ctrl", "Control"),
        (.alt, "⌥", "Option"), (.shift, "⇧", "Shift"),
    ]
}

/// How the pad and the keys come: once the rows are well on their way out,
/// from a little below.
private enum HandsPlace {
    static let start: CGFloat = 0.3
    static let rise: CGFloat = 28
}

/// The pad comes as the rows go, and makes way for the keyboard.
private struct PadPlace: ViewModifier {
    let motion: MachineMotion

    /// The keyboard has come this far when the pad is gone.
    private static let keyboardTakes: CGFloat = 90

    func body(content: Content) -> some View {
        let rows = motion.rows, pad = rows.pad
        let presence = rows.hands.value.smooth(HandsPlace.start, 1) * (1 - rows.lift.value.ramp(0, Self.keyboardTakes))
        content
            .frame(width: pad.width, height: max(0, pad.height))
            .offset(x: pad.minX, y: pad.minY + HandsPlace.rise * (1 - presence))
            .opacity(presence)
    }
}

private struct KeysPlace: ViewModifier {
    let motion: MachineMotion

    func body(content: Content) -> some View {
        let rows = motion.rows, presence = rows.hands.value.smooth(HandsPlace.start, 1)
        content
            .padding(.horizontal, Layout.edge)
            .offset(y: rows.keysTop - rows.lift.value + HandsPlace.rise * (1 - presence))
            .opacity(presence)
    }
}

private extension ArrowKey.Direction {
    var key: LiveViewRemote.Key {
        switch self {
        case .up: .up
        case .down: .down
        case .left: .left
        case .right: .right
        }
    }
}
