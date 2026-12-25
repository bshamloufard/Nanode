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
        configuration.userContentController.addUserScript(
            WKUserScript(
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
            var b = URLComponents(url: page.url, resolvingAgainstBaseURL: false)
        else { return false }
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
            let json = String(data: data, encoding: .utf8)
        else { return nil }
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("nanode-rules-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        guard (try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)) != nil,
            let store = WKContentRuleListStore(url: directory)
        else { return nil }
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
        for name in (try? FileManager.default.contentsOfDirectory(atPath: tmp.path)) ?? []
        where name.hasPrefix("nanode-rules-") {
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

        init(
            page: LiveViewPage, remote: LiveViewRemote, interactive: Bool,
            onState: @escaping (LiveViewRemote.PageState) -> Void
        ) {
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

        func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy
        {
            // The given page, in the main frame, once; nothing else.
            guard action.targetFrame?.isMainFrame == true, LiveViewScreen.isThePage(action.request.url, page),
                webView.url == nil || LiveViewScreen.isThePage(webView.url, page)
            else { return .cancel }
            return .allow
        }

        func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse) async
            -> WKNavigationResponsePolicy
        {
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

        func webView(
            _ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: any Error
        ) {
            onState(.failed)
        }

        func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
            onState(.failed)
        }

        /// No windows, ever.
        func webView(
            _ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
            for navigationAction: WKNavigationAction, windowFeatures: WKWindowFeatures
        ) -> WKWebView? {
            nil
        }

        /// No link previews or context menus.
        func webView(_ webView: WKWebView, contextMenuConfigurationFor elementInfo: WKContextMenuElementInfo) async
            -> UIContextMenuConfiguration?
        {
            nil
        }

        /// No camera, microphone or other device access.
        func webView(
            _ webView: WKWebView, decideMediaCapturePermissionsFor origin: WKSecurityOrigin,
            initiatedBy frame: WKFrameInfo, type: WKMediaCaptureType
        ) async -> WKPermissionDecision {
            .deny
        }
    }
}
