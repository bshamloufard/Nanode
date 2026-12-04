import SwiftUI

/// Which model drives the UI.
///
/// `.demo` runs entirely on sample data and a scripted agent (everything in
/// `Sample/`). The real model, built on NanodeKit, replaces it: add a case,
/// return the real model from `makeModel()`, and make it `current`.
enum AppEnvironment {
    case demo

    static let current: AppEnvironment = .demo

    @MainActor
    static func makeModel() -> any AppModel {
        switch current {
        case .demo:
            DemoAppModel(launchArguments: ProcessInfo.processInfo.arguments)
        }
    }
}

@main
struct NanodeApp: App {
    @State private var model: any AppModel = AppEnvironment.makeModel()

    var body: some Scene {
        WindowGroup {
            RootView(model: model)
                .preferredColorScheme(.dark)
                .tint(Palette.text)
                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        }
    }
}
