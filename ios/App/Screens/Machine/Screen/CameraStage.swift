import SwiftUI
import UIKit

/// Shows `content` (the live web view, or the demo's sample screen) through a camera.
///
/// The caller gives the stage its frame, keeps `camera.viewport` equal to
/// that frame's size, and draws the clip, the hairline and the
/// corners around it. Every touch on the stage is the stage's: the content
/// never takes one.
struct CameraStage<Content: View>: View {
    @Binding var camera: ScreenCamera
    /// Pinch and pan: off while the machine is only looked at.
    var gestures = true
    /// A tap, as a desktop point: a click while the user drives, a step back while they look.
    var tap: ((CGPoint) -> Void)?
    /// The user's pointer, in desktop pixels, drawn over the content. Nil draws nothing.
    var pointer: CGPoint?
    @ViewBuilder var content: () -> Content

    /// The zoom the content is really laid out at. While the camera's zoom
    /// moves, only a transform follows it (a web view relaid out on every
    /// frame of a pinch is slow, and one scaled up is soft); once it rests,
    /// the content is laid out at the new zoom. Nil until it first rests:
    /// the content is laid out at the camera's zoom.
    @State private var layoutZoom: CGFloat? = nil

    /// How long the zoom rests before the content is laid out again: longer
    /// than a camera move's animation, so the real size never lands while
    /// the transform is still moving.
    private static var settleDelay: Duration { .seconds(0.95) }

    var body: some View {
        let layout = layoutZoom ?? camera.zoom
        let desktop = ScreenCamera.desktop
        Palette.card
            .overlay(alignment: .topLeading) {
                content()
                    .frame(width: desktop.width * layout, height: desktop.height * layout)
                    .scaleEffect(layout > 0 ? camera.zoom / layout : 1, anchor: .topLeading)
                    .offset(x: camera.origin.x, y: camera.origin.y)
                    .allowsHitTesting(false)
            }
            .clipped()
            .contentShape(.rect)
            .gesture(CameraPan(isEnabled: gestures) { camera.pan(by: $0) })
            .gesture(CameraPinch(isEnabled: gestures) { camera.zoom(by: $0, about: $1) })
            .gesture(SpatialTapGesture().onEnded { tap?(camera.desktopPoint(at: $0.location)) }, isEnabled: tap != nil)
            .overlay(alignment: .topLeading) { pointerMark }
            .task(id: camera.zoom) {
                guard layoutZoom != camera.zoom else { return }
                do { try await Task.sleep(for: Self.settleDelay) } catch { return }
                var settle = Transaction()
                settle.disablesAnimations = true
                withTransaction(settle) { layoutZoom = camera.zoom }
            }
    }

    // MARK: The pointer

    @ViewBuilder private var pointerMark: some View {
        if let pointer {
            let point = camera.viewPoint(of: pointer)
            if CGRect(origin: .zero, size: camera.viewport).contains(point) {
                // Near the frame's right or bottom edge the tag goes to
                // the pointer's other side, so the frame never cuts it.
                PointerMark(
                    tagLeads: point.x > camera.viewport.width - PointerMark.tagReach.width,
                    tagRises: point.y > camera.viewport.height - PointerMark.tagReach.height
                )
                .offset(x: point.x, y: point.y)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
            }
        }
    }
}

// MARK: - The user's pointer

/// The user's pointer over the machine's screen: an arrow whose tip is the
/// point, and a "You" tag below and to the right of it (or on the other
/// side, where there is no room). It keeps its size at every zoom.
private struct PointerMark: View {
    /// The tag goes left of the point.
    var tagLeads = false
    /// The tag goes above the point.
    var tagRises = false

    /// The room the tag takes right of and below the point.
    static let tagReach = CGSize(width: 56, height: 40)
    private static let arrow = CGSize(width: 14, height: 18)

    var body: some View {
        ZStack(alignment: .topLeading) {
            PointerArrow()
                .fill(Tone.user.color)
                .stroke(Palette.onPrimary, style: StrokeStyle(lineWidth: 1, lineJoin: .round))
                .frame(width: Self.arrow.width, height: Self.arrow.height)
            Text("You")
                .type(.caption, weight: .semibold)
                .foregroundStyle(Palette.onPrimary)
                .padding(.horizontal, Spacing.snug)
                .padding(.vertical, Spacing.xxs)
                .background(Tone.user.color, in: .capsule)
                .fixedSize()
                // Hung from the corner of an empty frame, so either side
                // works without knowing the tag's size.
                .frame(
                    width: 0, height: 0,
                    alignment: Alignment(
                        horizontal: tagLeads ? .trailing : .leading, vertical: tagRises ? .bottom : .top)
                )
                .offset(x: tagLeads ? -Spacing.xxs : Spacing.m, y: tagRises ? -Spacing.xxs : Self.arrow.width)
        }
    }
}

/// The classic pointer arrow, its tip at the top-left corner.
private nonisolated struct PointerArrow: Shape {
    func path(in rect: CGRect) -> Path {
        // Drawn on a 12 × 17 grid and stretched to the rect.
        let points: [CGPoint] = [
            CGPoint(x: 0, y: 0), CGPoint(x: 0, y: 15), CGPoint(x: 3.6, y: 11.6), CGPoint(x: 6, y: 17),
            CGPoint(x: 8.4, y: 16), CGPoint(x: 6.1, y: 10.8), CGPoint(x: 11, y: 10.8),
        ]
        var path = Path()
        path.addLines(
            points.map {
                CGPoint(x: rect.minX + $0.x * rect.width / 12, y: rect.minY + $0.y * rect.height / 17)
            })
        path.closeSubpath()
        return path
    }
}

// MARK: - Gestures

/// The camera's pan and pinch run together, so two fingers zoom about
/// their centre and move with it. A drag that starts on the stage is the
/// camera's: a pan above it (the panel's own sideways swipe) waits for the
/// camera's pan to fail, which it does only when the finger lifts without
/// moving.
private final class StageGestures: NSObject, UIGestureRecognizerDelegate {
    var lastTranslation: CGPoint = .zero
    var lastScale: CGFloat = 1
    var touches = 0

    func gestureRecognizer(
        _ recognizer: UIGestureRecognizer,
        shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer
    ) -> Bool {
        other.delegate is StageGestures
    }

    func gestureRecognizer(
        _ recognizer: UIGestureRecognizer,
        shouldBeRequiredToFailBy other: UIGestureRecognizer
    ) -> Bool {
        recognizer is UIPanGestureRecognizer && other is UIPanGestureRecognizer && !(other.delegate is StageGestures)
    }
}

/// One or two fingers moving the desktop: reports each step's movement in points.
private struct CameraPan: UIGestureRecognizerRepresentable {
    var isEnabled: Bool
    var onChanged: (CGSize) -> Void

    func makeCoordinator(converter: CoordinateSpaceConverter) -> StageGestures {
        StageGestures()
    }

    func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
        let pan = UIPanGestureRecognizer()
        pan.maximumNumberOfTouches = 2
        pan.delegate = context.coordinator
        return pan
    }

    func updateUIGestureRecognizer(_ recognizer: UIPanGestureRecognizer, context: Context) {
        recognizer.isEnabled = isEnabled
    }

    func handleUIGestureRecognizerAction(_ recognizer: UIPanGestureRecognizer, context: Context) {
        let state = context.coordinator
        let translation = context.converter.localTranslation ?? .zero
        switch recognizer.state {
        case .began:
            state.lastTranslation = translation
            state.touches = recognizer.numberOfTouches
        case .changed:
            // A finger landed or lifted: the centre jumps, so start again from here.
            guard recognizer.numberOfTouches == state.touches else {
                state.lastTranslation = translation
                state.touches = recognizer.numberOfTouches
                return
            }
            let step = CGSize(
                width: translation.x - state.lastTranslation.x, height: translation.y - state.lastTranslation.y)
            state.lastTranslation = translation
            onChanged(step)
        default:
            break
        }
    }
}

/// Two fingers pinching: reports each step's scale and the fingers' centre, in points.
private struct CameraPinch: UIGestureRecognizerRepresentable {
    var isEnabled: Bool
    var onChanged: (_ factor: CGFloat, _ centre: CGPoint) -> Void

    func makeCoordinator(converter: CoordinateSpaceConverter) -> StageGestures {
        StageGestures()
    }

    func makeUIGestureRecognizer(context: Context) -> UIPinchGestureRecognizer {
        let pinch = UIPinchGestureRecognizer()
        pinch.delegate = context.coordinator
        return pinch
    }

    func updateUIGestureRecognizer(_ recognizer: UIPinchGestureRecognizer, context: Context) {
        recognizer.isEnabled = isEnabled
    }

    func handleUIGestureRecognizerAction(_ recognizer: UIPinchGestureRecognizer, context: Context) {
        let state = context.coordinator
        switch recognizer.state {
        case .began:
            state.lastScale = recognizer.scale
            state.touches = recognizer.numberOfTouches
        case .changed:
            // One finger left, or one came back: nothing to scale about until two move again.
            guard recognizer.numberOfTouches == 2, state.touches == 2 else {
                state.lastScale = recognizer.scale
                state.touches = recognizer.numberOfTouches
                return
            }
            let factor = recognizer.scale / state.lastScale
            state.lastScale = recognizer.scale
            onChanged(factor, context.converter.localLocation)
        default:
            break
        }
    }
}
