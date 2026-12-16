import SwiftUI
import UIKit

/// The live panels and the menu are siblings, with the blur between them:
/// the thread goes out of focus and the list over it stays sharp.
struct SidebarHost<Content: View>: UIViewControllerRepresentable {
    let state: SidebarState
    let motion: PanelMotion
    let canOpen: () -> Bool
    let actions: AppActions
    let openSettings: () -> Void
    let confirmDelete: (ThreadRowState) -> Void
    @ViewBuilder let content: () -> Content

    func makeUIViewController(context: Context) -> Controller {
        let controller = Controller(content: content())
        controller.loadViewIfNeeded()
        motion.sidebar = controller.sidebar
        controller.sidebar.visibilityChanged = { [weak motion, weak controller] visible in
            motion?.sidebarVisible = visible
            if !visible { controller?.keyboardMovesPanels = true }
        }
        return controller
    }

    func updateUIViewController(_ controller: Controller, context: Context) {
        controller.panels.rootView = content()
        controller.sidebar.canOpen = canOpen
        let menu = controller.menu
        menu.actions = actions
        menu.onSettings = openSettings
        menu.confirmDelete = confirmDelete
        menu.configure(state)
    }

    final class Controller: UIViewController {
        let panels: UIHostingController<Content>
        let menu = SidebarView()
        private(set) var sidebar: SidebarTransition!

        /// Off while the keyboard is the search field's: searching must not
        /// resize the conversation behind the menu. Changed only when a
        /// search begins or is over, since the whole thread is laid out for it.
        var keyboardMovesPanels = true {
            didSet {
                guard keyboardMovesPanels != oldValue else { return }
                panels.safeAreaRegions = keyboardMovesPanels ? .all : .container
            }
        }

        init(content: Content) {
            panels = UIHostingController(rootView: content)
            super.init(nibName: nil, bundle: nil)
        }

        required init?(coder: NSCoder) { fatalError() }

        override func viewDidLoad() {
            super.viewDidLoad()
            view.backgroundColor = UIColor(Palette.background)
            addChild(panels)
            view.addSubview(panels.view)
            panels.didMove(toParent: self)
            view.addSubview(menu)
            sidebar = SidebarTransition(host: view, thread: panels.view, menu: menu,
                                        scrollers: [menu.scroll], apply: menu.apply)
            menu.onDismiss = { [weak self] in self?.sidebar.setOpen(false) }
            menu.onSearch = { [weak self] in self?.keyboardMovesPanels = false }
        }

        override func viewDidLayoutSubviews() {
            super.viewDidLayoutSubviews()
            panels.view.frame = view.bounds
            menu.frame = view.bounds
            sidebar.layout()
        }

        override func accessibilityPerformEscape() -> Bool {
            guard !menu.isHidden else { return super.accessibilityPerformEscape() }
            sidebar.setOpen(false)
            return true
        }
    }
}
