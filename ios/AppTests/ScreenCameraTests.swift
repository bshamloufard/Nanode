import CoreGraphics
import Testing

/// The machine screen's camera: stops, clamping, the gestures' arithmetic
/// and the follow rule, on the upright frame (386 × 362).
@Suite("Screen camera")
struct ScreenCameraTests {
    let frame = CGSize(width: 386, height: 362)

    func makeCamera(at stop: ScreenCamera.Stop = .fill) -> ScreenCamera {
        var camera = ScreenCamera(viewport: frame)
        camera.go(to: stop)
        return camera
    }

    func near(_ a: CGFloat, _ b: CGFloat, within tolerance: CGFloat = 0.001) -> Bool {
        abs(a - b) <= tolerance
    }

    func near(_ a: CGPoint, _ b: CGPoint, within tolerance: CGFloat = 0.001) -> Bool {
        near(a.x, b.x, within: tolerance) && near(a.y, b.y, within: tolerance)
    }

    /// The visible part is the whole frame's worth of desktop: nothing was cut off by the desktop's edge.
    func showsAFullFrame(_ camera: ScreenCamera) -> Bool {
        near(camera.visible.width, frame.width / camera.zoom) && near(camera.visible.height, frame.height / camera.zoom)
    }

    @Test func stopsOnTheUprightFrame() {
        let camera = makeCamera()
        #expect(near(camera.zoom(of: .fit), 0.3016, within: 0.0001))
        #expect(near(camera.zoom(of: .fill), 0.4525))
        #expect(near(camera.zoom(of: .close), 0.75))
    }

    @Test func startsAtFillCentredOnceTheFrameIsKnown() {
        var camera = ScreenCamera()
        camera.resize(to: frame)
        #expect(near(camera.zoom, 0.4525))
        #expect(near(camera.centre, CGPoint(x: 640, y: 400)))
        #expect(near(camera.origin.y, 0))
        #expect(camera.isCropped)
    }

    @Test func zoomStaysBetweenFitAndOne() {
        var camera = makeCamera()
        camera.zoom(by: 100, about: CGPoint(x: 193, y: 181))
        #expect(camera.zoom == ScreenCamera.maxZoom)
        camera.zoom(by: 0.001, about: CGPoint(x: 193, y: 181))
        #expect(near(camera.zoom, camera.zoom(of: .fit)))
    }

    @Test func theFrameNeverShowsPastTheDesktopAtFillAndClose() {
        for stop in [ScreenCamera.Stop.fill, .close] {
            for push in [CGSize(width: 5000, height: 5000), CGSize(width: -5000, height: -5000)] {
                var camera = makeCamera(at: stop)
                camera.pan(by: push)
                #expect(showsAFullFrame(camera))
                let farCorner = camera.viewPoint(of: CGPoint(x: 1280, y: 800))
                #expect(camera.origin.x <= 0.001 && camera.origin.y <= 0.001)
                #expect(farCorner.x >= frame.width - 0.001 && farCorner.y >= frame.height - 0.001)
            }
        }
    }

    @Test func fitLetterboxes() {
        let camera = makeCamera(at: .fit)
        #expect(near(camera.origin.x, 0))
        #expect(camera.origin.y > 0)
        #expect(near(camera.origin.y, (frame.height - 800 * camera.zoom) / 2))
        #expect(!camera.isCropped)
        #expect(near(camera.visible.width, 1280) && near(camera.visible.height, 800))
        #expect(near(camera.visible.origin, .zero))
    }

    @Test func viewAndDesktopPointsRoundTrip() {
        var camera = makeCamera(at: .close)
        camera.pan(by: CGSize(width: 40, height: -30))
        let pixel = CGPoint(x: 700, y: 420)
        #expect(near(camera.desktopPoint(at: camera.viewPoint(of: pixel)), pixel))
        let point = CGPoint(x: 50, y: 300)
        #expect(near(camera.viewPoint(of: camera.desktopPoint(at: point)), point))
        // Off the desktop, a view point lands on its nearest pixel.
        #expect(makeCamera(at: .fit).desktopPoint(at: CGPoint(x: -10, y: 0)) == CGPoint(x: 0, y: 0))
        #expect(ScreenCamera.clamped(CGPoint(x: 2000, y: 900)) == CGPoint(x: 1279, y: 799))
    }

    @Test func aPinchKeepsThePointUnderTheFingers() {
        var camera = makeCamera(at: .close)
        let fingers = CGPoint(x: 100, y: 100)
        let under = camera.desktopPoint(at: fingers)
        camera.zoom(by: 1.1, about: fingers)
        #expect(near(camera.zoom, 0.825))
        #expect(near(camera.viewPoint(of: under), fingers))
    }

    @Test func panFollowsTheFingerAndStopsAtTheEdge() {
        var camera = makeCamera()
        let before = camera.origin
        camera.pan(by: CGSize(width: 10, height: 0))
        #expect(near(camera.origin.x, before.x + 10))
        // Fill shows the whole height: a vertical drag moves nothing.
        camera.pan(by: CGSize(width: 0, height: 30))
        #expect(near(camera.origin.y, 0))
        camera.pan(by: CGSize(width: 1000, height: 0))
        #expect(near(camera.origin.x, 0))
        camera.pan(by: CGSize(width: -5000, height: 0))
        #expect(near(camera.origin.x + 1280 * camera.zoom, frame.width))
    }

    @Test func doubleTapTogglesFillAndCloseAboutThePoint() {
        var camera = makeCamera()
        let tap = CGPoint(x: 300, y: 200)
        let under = camera.desktopPoint(at: tap)
        camera.toggle(at: tap)
        #expect(near(camera.zoom, 0.75))
        #expect(near(camera.viewPoint(of: under), tap))
        camera.toggle(at: tap)
        #expect(near(camera.zoom, 0.4525))
        // Nearer than Close goes back to Fill too.
        camera.zoom(by: 2, about: tap)
        camera.toggle(at: tap)
        #expect(near(camera.zoom, 0.4525))
    }

    @Test func followLeavesAPointerInsideAlone() {
        var camera = makeCamera(at: .close)
        let before = camera
        camera.follow(CGPoint(x: 640, y: 400))
        #expect(camera == before)
    }

    @Test func followPansTheLeastThatBringsThePointerInside() {
        var camera = makeCamera(at: .close)
        let pointer = CGPoint(x: 900, y: 400)
        camera.follow(pointer)
        #expect(near(camera.viewPoint(of: pointer), CGPoint(x: frame.width - 24, y: 181)))

        var up = makeCamera(at: .close)
        let high = CGPoint(x: 640, y: 120)
        up.follow(high)
        #expect(near(up.viewPoint(of: high).y, 24))
    }

    @Test func followStopsAtTheDesktopsEdge() {
        var camera = makeCamera(at: .close)
        camera.follow(CGPoint(x: 1279, y: 799))
        #expect(showsAFullFrame(camera))
        #expect(near(camera.visible.maxX, 1280) && near(camera.visible.maxY, 800))
    }

    @Test func resizeKeepsAStop() {
        var fit = makeCamera(at: .fit)
        fit.resize(to: CGSize(width: 402, height: 300))
        #expect(near(fit.zoom, 402 / 1280))

        var fill = makeCamera()
        fill.resize(to: CGSize(width: 300, height: 400))
        #expect(near(fill.zoom, 0.5))

        var free = makeCamera()
        free.zoom(by: 1.2, about: CGPoint(x: 193, y: 181))
        let zoom = free.zoom
        free.resize(to: CGSize(width: 402, height: 362))
        #expect(near(free.zoom, zoom))
    }

    @Test func aZeroFrameIsSafe() {
        var camera = ScreenCamera()
        let numbers = [
            camera.zoom, camera.centre.x, camera.centre.y, camera.origin.x, camera.origin.y,
            camera.visible.width, camera.pointerGain,
            camera.desktopPoint(at: CGPoint(x: 10, y: 10)).x,
        ]
        #expect(numbers.allSatisfy { $0.isFinite })
        #expect(camera.zoom > 0)
        camera.zoom(by: 2, about: .zero)
        camera.pan(by: CGSize(width: 10, height: 10))
        camera.follow(CGPoint(x: 100, y: 100))
        camera.toggle(at: .zero)
        #expect(camera.zoom.isFinite && camera.centre.x.isFinite && camera.centre.y.isFinite)
    }

    @Test func pointerGainAtClose() {
        #expect(near(makeCamera(at: .close).pointerGain, 1.6))
    }
}
