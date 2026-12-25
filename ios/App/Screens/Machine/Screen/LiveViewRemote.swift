import SwiftUI
import WebKit

/// The app's narrow line to the page it loaded: keys, text and the
/// pointer, sent by calling noVNC's own objects (`UI.rfb.sendKey`,
/// `_sendMouse`, `viewOnly`). Each call first checks that the web view
/// still shows that page. The page cannot call back.
@MainActor
final class LiveViewRemote {
    enum PageState: Equatable { case loading, ready, failed, disconnected }

    /// The keys the panel sends by name: its key row's, the arrow pad's,
    /// and the keyboard's Return and Backspace.
    enum Key: String, Identifiable {
        case escape, tab, ctrl, alt, shift, left, up, down, right, enter, backspace
        var id: String { rawValue }
        var isModifier: Bool { self == .ctrl || self == .alt || self == .shift }
    }

    /// The pointer's buttons, as their bits in the RFB button mask.
    enum PointerButton: Int, Sendable { case left = 1, right = 4 }

    private weak var webView: WKWebView?
    private var page: LiveViewPage?
    private var ready = false
    private var viewOnly = true
    /// Calls run one after another, so keys arrive in the order typed.
    private var chain: Task<Void, Never>?

    /// Where the pointer is, in desktop pixels, and which buttons are down
    /// (the RFB mask). The page keeps neither between calls.
    private var pointer = CGPoint.zero
    private var mask = 0
    /// Wheel travel not yet sent, in desktop pixels.
    private var wheel = CGVector.zero
    /// The move waiting in the chain, if one is: newer moves change its
    /// target instead of queueing behind it.
    private var waitingMove: PendingMove?

    /// A move's target, read when the move is sent. A `nil` point drops it.
    private final class PendingMove {
        var point: CGPoint?
        init(_ point: CGPoint) { self.point = point }
    }

    /// noVNC's own wheel step (`WHEEL_STEP` in 1.3.0's `core/rfb.js`):
    /// this much travel is one notch of the wheel.
    private static let wheelStep: CGFloat = 50

    func attach(_ webView: WKWebView, page: LiveViewPage) {
        self.webView = webView
        self.page = page
        ready = false
        resetPointer()
    }

    func detach(_ webView: WKWebView) {
        guard self.webView === webView else { return }
        self.webView = nil
        page = nil
        ready = false
        chain?.cancel()
        chain = nil
        watch?.cancel()
        watch = nil
        resetPointer()
    }

    /// What the page shows now, to stand in for it once it is gone. It is
    /// kept in memory only.
    func picture() async -> UIImage? {
        try? await webView?.takeSnapshot(configuration: nil)
    }

    private func resetPointer() {
        waitingMove?.point = nil
        waitingMove = nil
        pointer = .zero
        mask = 0
        wheel = .zero
    }

    private var watch: Task<Void, Never>?

    /// The page loaded: watch noVNC's connection state (the class it puts
    /// on the document) until it connects, then while it stays connected.
    /// The answer is checked against the four states noVNC has.
    func pageReady(_ report: @escaping (PageState) -> Void) {
        ready = true
        watch?.cancel()
        watch = Task { [weak self] in
            var connected = false
            var waited = 0.0
            while !Task.isCancelled {
                guard let self, let state = await self.connectionState() else { return }
                if state == "connected" {
                    if !connected {
                        connected = true
                        self.apply()
                        report(.ready)
                    }
                } else if state == "connecting" {
                    if !connected, waited > 30 { report(.disconnected); return }
                } else if connected || waited > 30 {
                    // noVNC's own disconnected overlay is hidden; the panel says it.
                    report(.disconnected)
                    return
                }
                waited += 1
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    private func connectionState() async -> String? {
        guard ready, let webView, let page, LiveViewScreen.isThePage(webView.url, page) else { return nil }
        let answer = try? await webView.callAsyncJavaScript(
            """
            const c = document.documentElement.classList;
            if (c.contains('noVNC_connected')) return 'connected';
            if (c.contains('noVNC_connecting') || c.contains('noVNC_reconnecting')) return 'connecting';
            if (c.contains('noVNC_disconnecting')) return 'disconnecting';
            return 'other';
            """, arguments: [:], in: nil, contentWorld: .page)
        guard let text = answer as? String, ["connected", "connecting", "disconnecting", "other"].contains(text) else {
            return "other"
        }
        return text
    }

    func setViewOnly(_ value: Bool) {
        if value {
            // A button still down would stay down on the machine. It is
            // released first, while the page still sends pointer events.
            waitingMove?.point = nil
            waitingMove = nil
            wheel = .zero
            if mask != 0 {
                mask = 0
                sendPointer([0])
            }
        }
        viewOnly = value
        apply()
    }

    // MARK: The pointer

    /// Moves the pointer to a desktop pixel. Only the newest target of a
    /// run of moves is sent, so a slow page never plays back old positions.
    func movePointer(to point: CGPoint) {
        // Kept even while nothing may be sent, so the first click after
        // control arrives lands where the panel drew the pointer.
        pointer = point
        guard !viewOnly else { return }
        if let waitingMove {
            waitingMove.point = point
            return
        }
        let move = PendingMove(point)
        if run("return await pointer(x, y, [mask]);", ["mask": mask], move: move) {
            waitingMove = move
        }
    }

    /// Presses or releases a button where the pointer is.
    func button(_ button: PointerButton, down: Bool) {
        guard !viewOnly else { return }
        if down { mask |= button.rawValue } else { mask &= ~button.rawValue }
        sendPointer([mask])
    }

    func click(_ button: PointerButton = .left) {
        self.button(button, down: true)
        self.button(button, down: false)
    }

    /// Wheel travel in desktop pixels: positive `dy` scrolls down, positive
    /// `dx` right. A notch is sent per ``wheelStep``; the rest waits for
    /// more travel.
    func scroll(dx: CGFloat, dy: CGFloat) {
        guard !viewOnly else { return }
        var travel = CGVector(dx: wheel.dx + dx, dy: wheel.dy + dy)
        var masks: [Int] = []
        // A notch is its bit pressed and released: 8 up, 16 down, 32 left, 64 right.
        func notches(_ amount: inout CGFloat, back: Int, forward: Int) {
            let count = Int(amount / Self.wheelStep)
            amount -= CGFloat(count) * Self.wheelStep
            for _ in 0..<abs(count) { masks += [mask | (count < 0 ? back : forward), mask] }
        }
        notches(&travel.dy, back: 8, forward: 16)
        notches(&travel.dx, back: 32, forward: 64)
        wheel = travel
        if !masks.isEmpty { sendPointer(masks) }
    }

    /// Sends each mask in turn at the pointer's position. Never dropped:
    /// it seals any waiting move (see ``run``), so it keeps its place.
    private func sendPointer(_ masks: [Int]) {
        run(
            "return await pointer(x, y, masks);",
            ["x": Double(pointer.x), "y": Double(pointer.y), "masks": masks])
    }

    /// One key, pressed and released, with these modifiers held around it.
    /// Paced and stoppable like typed text (``cancelTyping()``).
    func press(_ key: Key, modifiers: [Key] = []) {
        guard !viewOnly else { return }
        run(
            """
            const k = await keys();
            if (!k) return false;
            for (const m of modifiers) k.rfb.sendKey(k.map[m][0], k.map[m][1], true);
            k.rfb.sendKey(k.map[key][0], k.map[key][1]);
            for (const m of modifiers.slice().reverse()) k.rfb.sendKey(k.map[m][0], k.map[m][1], false);
            await k.pause();
            return true;
            """, ["key": key.rawValue, "modifiers": modifiers.map(\.rawValue)], typing: typingGeneration)
    }

    /// Text typed one character per call, so it can be stopped between
    /// characters (``cancelTyping()``). A newline is Return.
    func type(_ text: String, modifiers: [Key] = []) {
        guard !viewOnly, !text.isEmpty else { return }
        let generation = typingGeneration
        var first = true
        for ch in text {
            let held = first ? modifiers.map(\.rawValue) : []
            first = false
            run(
                """
                const k = await keys();
                if (!k) return false;
                for (const m of held) k.rfb.sendKey(k.map[m][0], k.map[m][1], true);
                if (ch === '\\n') k.rfb.sendKey(k.map.enter[0], k.map.enter[1]);
                else k.rfb.sendKey(k.syms.lookup(ch.codePointAt(0)));
                for (const m of held.slice().reverse()) k.rfb.sendKey(k.map[m][0], k.map[m][1], false);
                // Paced: the desktop's server drops keys sent back to back.
                await k.pause();
                return true;
                """, ["ch": String(ch), "held": held], typing: generation)
        }
    }

    /// Stops sending the keys and text still queued (control was lost, the
    /// panel closed, the app went inactive).
    func cancelTyping() {
        typingGeneration += 1
    }

    private var typingGeneration = 0

    private func apply() {
        run(
            """
            const k = await keys();
            if (!k) return false;
            k.rfb.viewOnly = viewOnly;
            if (!viewOnly) k.rfb.focus();
            return true;
            """, ["viewOnly": viewOnly])
    }

    /// Runs `body` in the page, after a prelude that finds noVNC's objects
    /// (the same module instances the page loaded), only while the web view
    /// shows the page this remote was given. Returns whether it was queued.
    ///
    /// A `move` gets its `x` and `y` from its target when it is sent, and
    /// stops being the waiting move then. Anything else queued seals the
    /// waiting move: later moves queue behind it, so the page sees the
    /// move as it stood, this call, then newer moves.
    @discardableResult
    private func run(
        _ body: String, _ arguments: [String: Any], typing generation: Int? = nil,
        move: PendingMove? = nil
    ) -> Bool {
        guard ready, let webView, let page, LiveViewScreen.isThePage(webView.url, page) else { return false }
        if move == nil { waitingMove = nil }
        let prelude = """
            const keys = async () => {
              const base = document.baseURI;
              const ui = (await import(new URL('app/ui.js', base).href)).default;
              if (!ui || !ui.rfb) return null;
              const K = (await import(new URL('core/input/keysym.js', base).href)).default;
              const syms = (await import(new URL('core/input/keysymdef.js', base).href)).default;
              const map = {
                escape: [K.XK_Escape, 'Escape'], tab: [K.XK_Tab, 'Tab'],
                ctrl: [K.XK_Control_L, 'ControlLeft'], alt: [K.XK_Alt_L, 'AltLeft'],
                shift: [K.XK_Shift_L, 'ShiftLeft'],
                left: [K.XK_Left, 'ArrowLeft'], up: [K.XK_Up, 'ArrowUp'],
                down: [K.XK_Down, 'ArrowDown'], right: [K.XK_Right, 'ArrowRight'],
                enter: [K.XK_Return, 'Enter'], backspace: [K.XK_BackSpace, 'Backspace'] };
              const pause = () => new Promise((done) => setTimeout(done, 25));
              return { rfb: ui.rfb, map, syms, pause };
            };
            // One pointer event per mask at desktop pixel (x, y). Leans on
            // noVNC 1.3.0's private `rfb._sendMouse`, which sends nothing
            // unless connected and not view-only, and `rfb._display.scale`:
            // `_sendMouse` takes the canvas's CSS pixels and truncates
            // x / scale (the viewport stays at the origin with resize=scale),
            // so the pixel's centre is sent. A new noVNC is this one edit.
            const pointer = async (x, y, masks) => {
              const k = await keys();
              if (!k || typeof k.rfb._sendMouse !== 'function' || !k.rfb._display) return false;
              const s = k.rfb._display.scale;
              if (!(s > 0)) return false;
              for (const m of masks) k.rfb._sendMouse((x + 0.5) * s, (y + 0.5) * s, m);
              return true;
            };

            """
        let previous = chain
        chain = Task { [weak self, weak webView] in
            await previous?.value
            var arguments = arguments
            if let move {
                if self?.waitingMove === move { self?.waitingMove = nil }
                guard let point = move.point else { return }
                arguments["x"] = Double(point.x)
                arguments["y"] = Double(point.y)
            }
            guard let webView, !Task.isCancelled, LiveViewScreen.isThePage(webView.url, page) else { return }
            if let generation, generation != self?.typingGeneration { return }
            _ = try? await webView.callAsyncJavaScript(
                prelude + body, arguments: arguments, in: nil, contentWorld: .page)
        }
        return true
    }
}
