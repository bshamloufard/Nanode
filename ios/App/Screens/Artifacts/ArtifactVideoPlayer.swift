import AVKit
import SwiftUI

/// A recording in the system's full-screen player (`AVPlayerViewController`),
/// presented once, straight over the thread, as Photos and Safari do: its
/// own close button, AirPlay, scrubbing and speed. Nothing of the app's is
/// drawn under it or around it.
///
/// It opens on the tap. Until the bytes are on the phone it says
/// "Downloading…" in the player; an expired or failed download is said
/// there too, and the user closes it the usual way. It plays when the bytes
/// are in. Closing it, by its button or a swipe down, closes the viewer.
///
/// Sits in the background of the root view, which keeps it in the window.
/// It reads the viewer itself (`withObservationTracking`): while the player
/// covers the screen SwiftUI does not update the views under it, so the
/// player would never hear that its bytes came.
struct ArtifactVideoPlayer: UIViewControllerRepresentable {
    /// The open viewer, when it is a recording; read under observation.
    let state: @MainActor () -> ArtifactViewerState?
    let close: () -> Void

    func makeUIViewController(context: Context) -> Host { Host(state: state) }

    func updateUIViewController(_ host: Host, context: Context) {
        host.close = close
    }

    final class Host: UIViewController {
        var close: () -> Void = {}
        private let read: @MainActor () -> ArtifactViewerState?
        private var state: ArtifactViewerState?
        private var player: AVPlayerViewController?
        private let message = Message()
        private var observers: [NSObjectProtocol] = []

        init(state: @escaping @MainActor () -> ArtifactViewerState?) {
            read = state
            super.init(nibName: nil, bundle: nil)
        }

        required init?(coder: NSCoder) { nil }

        /// Shows what the viewer is now, and again whenever it changes.
        private func follow() {
            let next = withObservationTracking {
                read()
            } onChange: { [weak self] in
                Task { @MainActor in self?.follow() }
            }
            if next != state || (next != nil && player == nil) { show(next) }
        }

        override func viewDidLoad() {
            super.viewDidLoad()
            follow()
            view.isUserInteractionEnabled = false
            // The app switcher's snapshot shows no artifact: the player is
            // hidden while the app is inactive.
            let center = NotificationCenter.default
            observers = [
                center.addObserver(forName: UIScene.willDeactivateNotification, object: nil, queue: .main) {
                    [weak self] _ in MainActor.assumeIsolated { self?.player?.view.isHidden = true }
                },
                center.addObserver(forName: UIScene.didActivateNotification, object: nil, queue: .main) {
                    [weak self] _ in MainActor.assumeIsolated { self?.player?.view.isHidden = false }
                },
            ]
        }

        isolated deinit {
            for observer in observers { NotificationCenter.default.removeObserver(observer) }
        }

        private func show(_ next: ArtifactViewerState?) {
            state = next
            guard let next else {
                // Closed by the model (sign-out, the thread went away).
                if let player, player.presentingViewController != nil, !player.isBeingDismissed {
                    player.dismiss(animated: true)
                }
                player = nil
                return
            }
            if player == nil { present(next) }
            update(next.phase)
        }

        /// Back on screen: the player was dismissed by the user.
        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            if let player, player.presentingViewController == nil {
                self.player = nil
                close()
            } else if player == nil, let state {
                // Asked for before this view was in a window.
                present(state)
                update(state.phase)
            }
        }

        private func present(_ state: ArtifactViewerState) {
            guard view.window != nil else { return }
            let player = AVPlayerViewController()
            player.player = AVPlayer()
            player.modalPresentationStyle = .fullScreen
            player.loadViewIfNeeded()
            if let overlay = player.contentOverlayView {
                message.place(in: overlay)
            }
            self.player = player
            // From the top of whatever is presented, so it lands over all of it.
            var top: UIViewController = self
            while let above = top.presentedViewController { top = above }
            top.present(player, animated: true)
        }

        private func update(_ phase: ArtifactViewerState.Phase) {
            guard let player else { return }
            switch phase {
            case .loading:
                message.show("Downloading…")
            case .expired:
                message.show("Expired. Stored files are kept for 30 days.")
            case .failed(let why):
                message.show("Couldn't open it. \(why)")
            case .ready(let content):
                message.hide()
                guard case .video(let file) = content,
                    (player.player?.currentItem?.asset as? AVURLAsset)?.url != file
                else { return }
                player.player?.replaceCurrentItem(with: AVPlayerItem(url: file))
                player.player?.play()
            }
        }
    }

    /// What the player says before it can play, under its play button.
    final class Message {
        private let label = UILabel()

        init() {
            label.translatesAutoresizingMaskIntoConstraints = false
            label.font = .preferredFont(forTextStyle: .subheadline)
            label.adjustsFontForContentSizeCategory = true
            label.textColor = UIColor(Palette.textTertiary)
            label.textAlignment = .center
            label.numberOfLines = 0
        }

        func place(in overlay: UIView) {
            overlay.addSubview(label)
            NSLayoutConstraint.activate([
                label.centerXAnchor.constraint(equalTo: overlay.centerXAnchor),
                // Clear of the player's own play button in the middle.
                label.topAnchor.constraint(equalTo: overlay.centerYAnchor, constant: 72),
                label.widthAnchor.constraint(lessThanOrEqualTo: overlay.widthAnchor, constant: -2 * Layout.edge),
            ])
        }

        func show(_ text: String) {
            label.isHidden = false
            label.text = text
        }

        func hide() {
            label.isHidden = true
        }
    }
}
