import UIKit

/// The UIKit side SwiftUI does not cover: the device token.
final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        PushCoordinator.shared.configure()
        // Before iOS runs a Live Activity's button, which may be what launched us.
        LiveActivityController.shared.configure()
        // Rule lists from earlier builds named the live view's host.
        LiveViewScreen.removeRetiredRuleLists()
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
