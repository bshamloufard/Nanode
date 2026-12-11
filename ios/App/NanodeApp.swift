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
        #if DEBUG
        ProcessInfo.processInfo.arguments.contains("-demoScene") ? .demo : .live
        #else
        // Release builds always talk to a server; the demo is not reachable.
        .live
        #endif
    }

    @MainActor
    static func makeModel() -> any AppModel {
        #if DEBUG
        if current == .demo { return DemoAppModel(launchArguments: ProcessInfo.processInfo.arguments) }
        #endif
        return LiveAppModel()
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
            root
                .preferredColorScheme(.dark)
                .tint(Palette.text)
                .appTextSizes()
                // `nanode://github-link?code=…`: taken only while a GitHub
                // linking this app started is in progress; ignored otherwise.
                .onOpenURL { url in (model as? LiveAppModel)?.handleIncomingURL(url) }
        }
        .onChange(of: scenePhase) { _, phase in
            // In the background the socket closes and pushes take over.
            guard let live = model as? LiveAppModel, phase != .inactive else { return }
            live.setForeground(phase == .active)
        }
    }

    /// The app, or in a debug build launched with `-statusMarks`, the
    /// status mark's gallery (`StatusMarkGallery`).
    @ViewBuilder
    private var root: some View {
        #if DEBUG
        if let mode = StatusMarkGallery.requested {
            StatusMarkGallery(mode: mode)
        } else {
            RootView(model: model)
        }
        #else
        RootView(model: model)
        #endif
    }
}
