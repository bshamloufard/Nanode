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
/// - The page starts view-only (`#view_only=true`), and the web view takes
///   no touches until the backend says the user holds control.
/// - The app talks to the page only through ``LiveViewRemote`` (keys and
///   text, by calling the page's own noVNC objects); the page has no way to
///   call the app: no script message handler is registered.
/// - Torn down with the view: when the page changes or the panel closes.
struct LiveViewScreen: UIViewRepresentable {
    let page: LiveViewPage
    let interactive: Bool
    let remote: LiveViewRemote
    var onState: (LiveViewRemote.PageState) -> Void = { _ in }

    func makeCoordinator() -> Coordinator { Coordinator(page: page, remote: remote, onState: onState) }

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
        webView.isUserInteractionEnabled = interactive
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
        if webView.isUserInteractionEnabled != interactive {
            webView.isUserInteractionEnabled = interactive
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
        weak var webView: WKWebView?
        private var loaded = false

        init(page: LiveViewPage, remote: LiveViewRemote, onState: @escaping (LiveViewRemote.PageState) -> Void) {
            self.page = page
            self.remote = remote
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

/// The app's narrow line to the page it loaded: keys and text, sent by
/// calling noVNC's own objects (`UI.rfb.sendKey`, `viewOnly`). Each call
/// first checks that the web view still shows that page. The page cannot
/// call back.
@MainActor
final class LiveViewRemote {
    enum PageState: Equatable { case loading, ready, failed, disconnected }

    /// The keys of the design's key row.
    enum Key: String, CaseIterable, Identifiable {
        case escape, tab, ctrl, alt, cmd, left, up, down, right, enter, backspace
        var id: String { rawValue }
        var isModifier: Bool { self == .ctrl || self == .alt || self == .cmd }
    }

    private weak var webView: WKWebView?
    private var page: LiveViewPage?
    private var ready = false
    private var viewOnly = true
    /// Calls run one after another, so keys arrive in the order typed.
    private var chain: Task<Void, Never>?

    func attach(_ webView: WKWebView, page: LiveViewPage) {
        self.webView = webView
        self.page = page
        ready = false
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
        viewOnly = value
        apply()
    }

    /// One key, pressed and released, with these modifiers held around it.
    func press(_ key: Key, modifiers: [Key] = []) {
        run("""
            const k = await keys();
            if (!k) return false;
            for (const m of modifiers) k.rfb.sendKey(k.map[m][0], k.map[m][1], true);
            k.rfb.sendKey(k.map[key][0], k.map[key][1]);
            for (const m of modifiers.slice().reverse()) k.rfb.sendKey(k.map[m][0], k.map[m][1], false);
            return true;
            """, ["key": key.rawValue, "modifiers": modifiers.map(\.rawValue)])
    }

    /// Text typed character by character (a newline is Return).
    /// Text typed one character per call, so it can be stopped between
    /// characters (``cancelTyping()``). A newline is Return.
    func type(_ text: String, modifiers: [Key] = []) {
        guard !text.isEmpty else { return }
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
                """, ["ch": String(ch), "held": held], typing: generation, delivered: 1)
        }
    }

    func backspace(_ count: Int) {
        guard count > 0 else { return }
        let generation = typingGeneration
        for _ in 0..<count {
            run("""
                const k = await keys();
                if (!k) return false;
                k.rfb.sendKey(k.map.backspace[0], k.map.backspace[1]);
                await k.pause();
                return true;
                """, [:], typing: generation, delivered: -1)
        }
    }

    /// Stops sending what is still queued of earlier typing (the field was
    /// cleared, control was lost). Returns how many characters reached the
    /// page since the last reset, and starts counting again.
    @discardableResult
    func cancelTyping() -> Int {
        typingGeneration += 1
        defer { delivered = 0 }
        return delivered
    }

    /// Starts counting again once everything queued so far has been sent.
    func resetCount() {
        let previous = chain
        chain = Task { [weak self] in
            await previous?.value
            self?.delivered = 0
        }
    }

    /// Characters typed into the page since the last reset (backspaces
    /// subtract).
    private(set) var delivered = 0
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
    /// shows the page this remote was given.
    private func run(_ body: String, _ arguments: [String: Any], typing generation: Int? = nil, delivered count: Int = 0) {
        guard ready, let webView, let page, LiveViewScreen.isThePage(webView.url, page) else { return }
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
                cmd: [K.XK_Super_L, 'MetaLeft'], left: [K.XK_Left, 'ArrowLeft'],
                up: [K.XK_Up, 'ArrowUp'], down: [K.XK_Down, 'ArrowDown'],
                right: [K.XK_Right, 'ArrowRight'], enter: [K.XK_Return, 'Enter'],
                backspace: [K.XK_BackSpace, 'Backspace'] };
              const pause = () => new Promise((done) => setTimeout(done, 25));
              return { rfb: ui.rfb, map, syms, pause };
            };

            """
        let previous = chain
        chain = Task { [weak self, weak webView] in
            await previous?.value
            guard let webView, !Task.isCancelled, LiveViewScreen.isThePage(webView.url, page) else { return }
            if let generation, generation != self?.typingGeneration { return }
            let sent = try? await webView.callAsyncJavaScript(
                prelude + body, arguments: arguments, in: nil, contentWorld: .page)
            if count != 0, (sent as? Bool) == true { self?.delivered += count }
        }
    }
}
