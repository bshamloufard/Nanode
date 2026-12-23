import SwiftUI
import WebKit

/// The live view: the noVNC page the control plane handed out, in a web
/// view locked to it (handoff 8.3).
///
/// - A non-persistent data store; nothing is cached or kept.
/// - Navigation: only the given page, once. No other page, no frame, no
///   window, no link preview, no text selection (so nothing to copy).
/// - A content rule list blocks every load that is not on the page's own
///   origin (its scripts, images and WebSocket are).
/// - The page starts view-only (`#view_only=true`) and stays so until the
///   backend says the user holds control.
/// - The web view never takes touches. The app's own gesture layer over
///   the frame owns every touch and sends the machine pointer events
///   through ``LiveViewRemote``.
/// - The app talks to the page only through ``LiveViewRemote`` (keys, text
///   and the pointer, by calling the page's own noVNC objects); the page
///   has no way to call the app: no script message handler is registered.
/// - Torn down with the view: when the page changes or the panel closes.
struct LiveViewScreen: UIViewRepresentable {
    let page: LiveViewPage
    let interactive: Bool
    let remote: LiveViewRemote
    var onState: (LiveViewRemote.PageState) -> Void = { _ in }

    func makeCoordinator() -> Coordinator {
        Coordinator(page: page, remote: remote, interactive: interactive, onState: onState)
    }

    func makeUIView(context: Context) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        configuration.preferences.isTextInteractionEnabled = false
        configuration.preferences.isFraudulentWebsiteWarningEnabled = false
        configuration.allowsInlineMediaPlayback = false
        configuration.dataDetectorTypes = []
        configuration.upgradeKnownHostsToHTTPS = false
        configuration.limitsNavigationsToAppBoundDomains = false
        // The page's own control bar (settings that change the host,
        // clipboard, disconnect) is hidden: the panel is the control bar.
        configuration.userContentController.addUserScript(WKUserScript(
            source: Self.hideControlsScript, injectionTime: .atDocumentEnd, forMainFrameOnly: true,
            in: .page))

        let webView = WKWebView(frame: .zero, configuration: configuration)
        webView.isOpaque = false
        webView.backgroundColor = UIColor(Palette.card)
        webView.scrollView.backgroundColor = UIColor(Palette.card)
        webView.scrollView.isScrollEnabled = false
        webView.scrollView.bounces = false
        webView.scrollView.contentInsetAdjustmentBehavior = .never
        webView.allowsLinkPreview = false
        webView.allowsBackForwardNavigationGestures = false
        webView.isInspectable = false
        webView.isUserInteractionEnabled = false
        webView.navigationDelegate = context.coordinator
        webView.uiDelegate = context.coordinator
        context.coordinator.webView = webView
        remote.attach(webView, page: page)
        remote.setViewOnly(!interactive)

        let origin = page.origin
        Task { @MainActor in
            // The rule list names the page's origin, so it is compiled into a
            // store of its own in a fresh temporary directory, removed as
            // soon as the list is in use: the host is never left on disk. A
            // list that does not compile means no page at all.
            guard let rules = await Self.originRules(origin) else {
                context.coordinator.onState(.disconnected)
                return
            }
            guard context.coordinator.webView === webView else { return }
            webView.configuration.userContentController.add(rules)
            context.coordinator.load()
        }
        return webView
    }

    func updateUIView(_ webView: WKWebView, context: Context) {
        context.coordinator.onState = onState
        // Only on a change: each call runs script in the page.
        if context.coordinator.interactive != interactive {
            context.coordinator.interactive = interactive
            remote.setViewOnly(!interactive)
        }
    }

    static func dismantleUIView(_ webView: WKWebView, coordinator: Coordinator) {
        coordinator.webView = nil
        coordinator.remote.detach(webView)
        webView.stopLoading()
        webView.navigationDelegate = nil
        webView.uiDelegate = nil
        webView.configuration.userContentController.removeAllUserScripts()
        webView.configuration.userContentController.removeAllContentRuleLists()
        // Drops the page and its WebSocket now, not when the view is freed.
        webView.loadHTMLString("", baseURL: nil)
    }

    // MARK: The page's address

    /// The page with noVNC's settings in the fragment, which never leaves
    /// the device: scaled to the view, view-only to start, no reconnect.
    static func address(of page: LiveViewPage) -> URL {
        var parts = URLComponents(url: page.url, resolvingAgainstBaseURL: false)
        parts?.fragment = "resize=scale&view_only=true&reconnect=false&show_dot=true&logging=error"
        return parts?.url ?? page.url
    }

    /// The same page, compared without its fragment.
    static func isThePage(_ url: URL?, _ page: LiveViewPage) -> Bool {
        guard let url, var a = URLComponents(url: url, resolvingAgainstBaseURL: false),
              var b = URLComponents(url: page.url, resolvingAgainstBaseURL: false) else { return false }
        a.fragment = nil
        b.fragment = nil
        return a.url == b.url
    }

    private static let hideControlsScript = """
        (function () {
          var style = document.createElement('style');
          style.textContent = '#noVNC_control_bar_anchor, #noVNC_hint_anchor, #noVNC_connect_dlg, \
        #noVNC_credentials_dlg, #noVNC_fallback_error, #noVNC_status, #noVNC_transition, \
        #noVNC_bell { display: none !important; } \
        body { background: #111113 !important; }';
          document.documentElement.appendChild(style);
        })();
        """

    /// Blocks every load that is not on the page's own origin (scheme, host
    /// and port), WebSockets included; nothing else of the URL is in it.
    private static func originRules(_ origin: String) async -> WKContentRuleList? {
        let escaped = NSRegularExpression.escapedPattern(for: origin + "/")
        let ws = NSRegularExpression.escapedPattern(
            for: origin.replacingOccurrences(of: "https://", with: "wss://")
                .replacingOccurrences(of: "http://", with: "ws://") + "/")
        let rules: [[String: Any]] = [
            ["trigger": ["url-filter": ".*"], "action": ["type": "block"]],
            ["trigger": ["url-filter": "^" + escaped], "action": ["type": "ignore-previous-rules"]],
            ["trigger": ["url-filter": "^" + ws], "action": ["type": "ignore-previous-rules"]],
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: rules),
              let json = String(data: data, encoding: .utf8) else { return nil }
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("nanode-rules-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        guard (try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)) != nil,
              let store = WKContentRuleListStore(url: directory) else { return nil }
        // The compiled list is mapped into memory; the directory goes at once.
        return try? await store.compileContentRuleList(forIdentifier: "live-view", encodedContentRuleList: json)
    }

    /// Identifiers earlier builds compiled into the default store; one of
    /// them named a live view's host.
    private static let retiredRuleListIDs = ["nanode-live-view-origin", "nanode-live-view-first-party"]

    /// At launch: removes them, and any temporary rule stores left behind.
    static func removeRetiredRuleLists() {
        if let store = WKContentRuleListStore.default() {
            for id in retiredRuleListIDs { store.removeContentRuleList(forIdentifier: id) { _ in } }
        }
        let tmp = FileManager.default.temporaryDirectory
        for name in (try? FileManager.default.contentsOfDirectory(atPath: tmp.path)) ?? [] where name.hasPrefix("nanode-rules-") {
            try? FileManager.default.removeItem(at: tmp.appendingPathComponent(name))
        }
    }

    // MARK: Delegate

    final class Coordinator: NSObject, WKNavigationDelegate, WKUIDelegate {
        let page: LiveViewPage
        let remote: LiveViewRemote
        var onState: (LiveViewRemote.PageState) -> Void
        /// What the page was last told, so it is told again only on a change.
        var interactive: Bool
        weak var webView: WKWebView?
        private var loaded = false

        init(page: LiveViewPage, remote: LiveViewRemote, interactive: Bool,
             onState: @escaping (LiveViewRemote.PageState) -> Void) {
            self.page = page
            self.remote = remote
            self.interactive = interactive
            self.onState = onState
        }

        func load() {
            guard let webView, !loaded else { return }
            loaded = true
            onState(.loading)
            webView.load(URLRequest(url: LiveViewScreen.address(of: page)))
        }

        func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
            // The given page, in the main frame, once; nothing else.
            guard action.targetFrame?.isMainFrame == true, LiveViewScreen.isThePage(action.request.url, page),
                  webView.url == nil || LiveViewScreen.isThePage(webView.url, page) else { return .cancel }
            return .allow
        }

        func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse) async -> WKNavigationResponsePolicy {
            guard response.isForMainFrame else { return .allow }
            if let http = response.response as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
                onState(.failed)
                return .cancel
            }
            return .allow
        }

        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
            guard LiveViewScreen.isThePage(webView.url, page) else { return }
            // Ready once noVNC says it is connected (the remote watches).
            remote.pageReady { [weak self] state in self?.onState(state) }
        }

        func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: any Error) {
            onState(.failed)
        }

        func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: any Error) {
            onState(.failed)
        }

        func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
            onState(.failed)
        }

        /// No windows, ever.
        func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
                     for navigationAction: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
            nil
        }

        /// No link previews or context menus.
        func webView(_ webView: WKWebView, contextMenuConfigurationFor elementInfo: WKContextMenuElementInfo) async
            -> UIContextMenuConfiguration?
        {
            nil
        }

        /// No camera, microphone or other device access.
        func webView(_ webView: WKWebView, decideMediaCapturePermissionsFor origin: WKSecurityOrigin,
                     initiatedBy frame: WKFrameInfo, type: WKMediaCaptureType) async -> WKPermissionDecision {
            .deny
        }
    }
}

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
        let answer = try? await webView.callAsyncJavaScript("""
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
        run("return await pointer(x, y, masks);",
            ["x": Double(pointer.x), "y": Double(pointer.y), "masks": masks])
    }

    /// One key, pressed and released, with these modifiers held around it.
    /// Paced and stoppable like typed text (``cancelTyping()``).
    func press(_ key: Key, modifiers: [Key] = []) {
        guard !viewOnly else { return }
        run("""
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
            run("""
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
        run("""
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
    private func run(_ body: String, _ arguments: [String: Any], typing generation: Int? = nil,
                     move: PendingMove? = nil) -> Bool {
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
