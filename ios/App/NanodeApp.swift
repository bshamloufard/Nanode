import SwiftUI

/// Which model drives the UI.
///
/// `.demo` runs entirely on sample data and a scripted agent (everything in
/// `Sample/`). The real model, built on NanodeKit, replaces it: add a case,
/// return the real model from `makeModel()`, and make it `current`.
enum AppEnvironment {
    case demo
    case live

    /// The real backend, unless the app is launched with `-demoScene …`
    /// (sample data and a scripted agent, for judging the design).
    static var current: AppEnvironment {
        ProcessInfo.processInfo.arguments.contains("-demoScene") ? .demo : .live
    }

    @MainActor
    static func makeModel() -> any AppModel {
        switch current {
        case .demo:
            DemoAppModel(launchArguments: ProcessInfo.processInfo.arguments)
        case .live:
            LiveAppModel()
        }
    }
}

@main
struct NanodeApp: App {
    /// The device token and the notification centre's delegate.
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @State private var model: any AppModel = AppEnvironment.makeModel()
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            RootView(model: model)
                .preferredColorScheme(.dark)
                .tint(Palette.text)
                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        }
        .onChange(of: scenePhase) { _, phase in
            // In the background the socket closes and pushes take over.
            guard let live = model as? LiveAppModel, phase != .inactive else { return }
            live.setForeground(phase == .active)
        }
    }
}
