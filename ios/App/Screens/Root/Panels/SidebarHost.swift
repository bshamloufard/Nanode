import SwiftUI
import UIKit

/// The thread and the two places beside it are siblings, each on a glass
/// of its own: the thread goes out of focus behind it, and what is on it
/// stays sharp. Its threads come in from the left, its machine from the
/// right.
struct SidebarHost<Thread: View, Machine: View>: UIViewControllerRepresentable {
    let state: SidebarState
    let motion: PanelMotion
    /// There is a thread, and so a machine beside it.
    let hasMachine: Bool
    let actions: AppActions
    let openSettings: () -> Void
    let confirmDelete: (ThreadRowState) -> Void
    @ViewBuilder let thread: () -> Thread
    @ViewBuilder let machine: () -> Machine

    func makeUIViewController(context: Context) -> Controller {
        let controller = Controller(thread: thread(), machine: machine(), motion: motion)
        controller.loadViewIfNeeded()
        return controller
    }

    func updateUIViewController(_ controller: Controller, context: Context) {
        controller.thread.rootView = thread()
        controller.machine.rootView = machine()
        controller.hasMachine = hasMachine
        let menu = controller.menu
        menu.actions = actions
        menu.onSettings = openSettings
        menu.confirmDelete = confirmDelete
        menu.configure(state)
    }

    final class Controller: UIViewController {
        let thread: UIHostingController<Thread>
        let machine: UIHostingController<Machine>
        let menu = SidebarView()
        var hasMachine = false
        private let backdrop = BackdropView()
        private let motion: PanelMotion
        private var transition: SidebarTransition?

        /// Off while the keyboard is the search field's or the machine's:
        /// neither resizes the conversation behind it. Changed only as such
        /// a use begins or is over, since the whole thread is laid out for it.
        private var keyboardMovesThread = true {
            didSet {
                guard keyboardMovesThread != oldValue else { return }
                thread.safeAreaRegions = keyboardMovesThread ? .all : .container
            }
        }

        init(thread: Thread, machine: Machine, motion: PanelMotion) {
            self.thread = UIHostingController(rootView: thread)
            self.machine = UIHostingController(rootView: machine)
            self.motion = motion
            super.init(nibName: nil, bundle: nil)
        }

        required init?(coder: NSCoder) { fatalError() }

        override func viewDidLoad() {
            super.viewDidLoad()
            view.backgroundColor = UIColor(Palette.background)
            machine.view.backgroundColor = .clear
            for child in [thread, machine] {
                addChild(child)
                view.addSubview(child.view)
                child.didMove(toParent: self)
            }
            view.insertSubview(backdrop, aboveSubview: thread.view)
            view.addSubview(menu)

            let threads = SidePlace(menu, opensToThe: .right, scrolls: menu.scroll) { [menu, backdrop] pose in
                backdrop.progress = pose.progress
                menu.apply(offset: pose.offset, listOpacity: pose.words, toolsOpacity: pose.tools)
            }
            threads.visibilityChanged = { [weak self] visible in
                self?.motion.threadsVisible = visible
                if !visible { self?.keyboardMovesThread = true }
            }
            let rows = motion.rows
            let machine = SidePlace(machine.view, opensToThe: .left, scrolls: machine.view) { rows.arrive($0) }
            machine.canOpen = { [weak self] in self?.hasMachine == true }
            machine.canLeave = { [weak self] in self?.motion.isDriving == false }
            machine.arrived = { [weak self] in
                self?.motion.machineShown = true
                self?.keyboardMovesThread = false
            }
            machine.visibilityChanged = { [weak self] visible in
                self?.motion.machineVisible = visible
                guard !visible else { return }
                self?.motion.machineShown = false
                self?.keyboardMovesThread = true
            }
            let transition = SidebarTransition(host: view, thread: thread.view, places: [threads, machine])
            self.transition = transition
            motion.showThreads = { [weak transition] in transition?.setOpen($0, threads) }
            motion.showMachine = { [weak transition] in transition?.setOpen($0, machine, animated: $1) }
            menu.onDismiss = { [weak transition] in transition?.setOpen(false, threads) }
            menu.onSearch = { [weak self] in self?.keyboardMovesThread = false }
        }

        override func viewDidLayoutSubviews() {
            super.viewDidLayoutSubviews()
            for part in [thread.view, machine.view, backdrop, menu] { part?.frame = view.bounds }
            transition?.layout()
        }

        override func accessibilityPerformEscape() -> Bool {
            if motion.threadsVisible {
                motion.showThreads(false)
            } else if motion.machineVisible, !motion.isDriving {
                motion.showMachine(false, true)
            } else {
                return super.accessibilityPerformEscape()
            }
            return true
        }
    }
}
