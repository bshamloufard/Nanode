import Foundation
import UIKit
import UserNotifications

/// What a push's tap may carry: a thread, a position and a kind, each
/// checked. Everything else in the payload is ignored.
nonisolated struct PushTarget: Sendable, Hashable {
    var threadID: String
    var seq: Int64
    var kind: String

    static let kinds: Set<String> = ["turn_done", "needs_input", "artifact"]

    /// Reads `thread_id` (a UUID), `seq` (a positive integer) and `kind`
    /// (one of the three the server sends); nil when any is missing or
    /// malformed.
    init?(userInfo: [AnyHashable: Any]) {
        guard let thread = userInfo["thread_id"] as? String, let uuid = UUID(uuidString: thread),
              thread.count == 36 else { return nil }
        let seq: Int64
        if let number = userInfo["seq"] as? NSNumber, CFNumberIsFloatType(number) == false,
           CFGetTypeID(number) != CFBooleanGetTypeID() {
            seq = number.int64Value
        } else {
            return nil
        }
        guard seq > 0, let kind = userInfo["kind"] as? String, Self.kinds.contains(kind) else { return nil }
        self.threadID = uuid.uuidString.lowercased()
        self.seq = seq
        self.kind = kind
    }
}

/// Push notifications: permission, the device token, taps and what shows
/// in the foreground. Nothing is ever done from a push but opening its
/// thread; no notification actions or categories are registered, and
/// nothing on screen is updated from a payload (the socket carries the
/// truth).
@MainActor
final class PushCoordinator: NSObject, UNUserNotificationCenterDelegate {
    static let shared = PushCoordinator()

    /// The APNs token as lower-case hex, once the system gave one.
    private(set) var token: String?
    /// Called with every new token.
    var onToken: (String) -> Void = { _ in }
    /// Called when the user taps a push (after validation). Until a
    /// listener is set, a tap waits in ``pendingTarget``.
    var onOpen: ((PushTarget) -> Void)? {
        didSet { if let onOpen, let target = takePendingTarget() { onOpen(target) } }
    }
    /// The thread on screen while the app is active, if any: its pushes
    /// show no banner.
    var visibleThreadID: () -> String? = { nil }
    /// A tap that arrived before anyone listened (a cold launch).
    private(set) var pendingTarget: PushTarget?

    /// At launch: become the notification centre's delegate (before the
    /// launch ends, so a tap that launched the app is delivered), and
    /// register again if permission was already given.
    func configure() {
        UNUserNotificationCenter.current().delegate = self
        registerIfAuthorized()
    }

    /// Asked the first time the user sends a message or starts a thread.
    func requestPermissionIfNeeded() {
        Task {
            let center = UNUserNotificationCenter.current()
            let settings = await center.notificationSettings()
            switch settings.authorizationStatus {
            case .notDetermined:
                let granted = (try? await center.requestAuthorization(options: [.alert, .sound])) ?? false
                if granted { UIApplication.shared.registerForRemoteNotifications() }
            case .authorized, .provisional, .ephemeral:
                UIApplication.shared.registerForRemoteNotifications()
            default:
                break
            }
        }
    }

    /// Registers for remote notifications when permission was given.
    func registerIfAuthorized() {
        Task {
            let settings = await UNUserNotificationCenter.current().notificationSettings()
            switch settings.authorizationStatus {
            case .authorized, .provisional, .ephemeral:
                UIApplication.shared.registerForRemoteNotifications()
            default:
                break
            }
        }
    }

    func didRegister(deviceToken: Data) {
        let hex = deviceToken.map { String(format: "%02x", $0) }.joined()
        token = hex
        onToken(hex)
    }

    /// Hands over a tap that came before the model was listening.
    func takePendingTarget() -> PushTarget? {
        defer { pendingTarget = nil }
        return pendingTarget
    }

    private func open(_ target: PushTarget) {
        if let onOpen { onOpen(target) } else { pendingTarget = target }
    }

    // MARK: UNUserNotificationCenterDelegate

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        let target = PushTarget(userInfo: notification.request.content.userInfo)
        return await MainActor.run {
            // A banner only for a thread that is not on screen.
            if let target, target.threadID == self.visibleThreadID()?.lowercased() { return [] }
            return [.banner, .list, .sound]
        }
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse
    ) async {
        guard response.actionIdentifier == UNNotificationDefaultActionIdentifier else { return }
        let target = PushTarget(userInfo: response.notification.request.content.userInfo)
        await MainActor.run { self.tapped(target) }
    }

    /// A tap on a push: only a valid target opens anything.
    private func tapped(_ target: PushTarget?) {
        guard let target else { return }
        open(target)
    }

    #if DEBUG
    /// For testing in the simulator, where a banner cannot be tapped by a
    /// script: `-devPushTap <payload.json>` runs a launch through the same
    /// path a tap on that payload takes.
    func simulateTapFromLaunchArguments() {
        let arguments = ProcessInfo.processInfo.arguments
        guard let i = arguments.firstIndex(of: "-devPushTap"), arguments.indices.contains(i + 1),
              let data = FileManager.default.contents(atPath: arguments[i + 1]),
              let payload = try? JSONSerialization.jsonObject(with: data) as? [AnyHashable: Any] else { return }
        tapped(PushTarget(userInfo: payload))
    }
    #endif
}

/// The UIKit side SwiftUI does not cover: the device token.
final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(
        _ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        PushCoordinator.shared.configure()
        // Before iOS runs a Live Activity's button, which may be what launched us.
        LiveActivityController.shared.configure()
        // Rule lists from earlier builds named the live view's host.
        LiveViewScreen.removeRetiredRuleLists()
        // The status mark's shader, compiled off the main thread.
        StatusMarkRenderer.prepare()
        #if DEBUG
        PushCoordinator.shared.simulateTapFromLaunchArguments()
        LiveActivityDemo.runIfRequested()
        #endif
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        PushCoordinator.shared.didRegister(deviceToken: deviceToken)
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: any Error) {
        // Nothing to show: pushes are a convenience; the event log is the record.
    }
}
