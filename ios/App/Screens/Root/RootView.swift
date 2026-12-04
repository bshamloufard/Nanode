import SwiftUI

/// Chooses between signing in, the "not allowed" screen and the app itself.
struct RootView: View {
    let model: any AppModel

    var body: some View {
        ZStack {
            Palette.background.ignoresSafeArea()
            switch model.session {
            case .signedOut(let state):
                SignInView(state: state, signIn: model.appActions.signIn)
                    .transition(.opacity)
            case .notAllowed(let email, let server):
                NotAllowedView(email: email, server: server, signOut: model.appActions.signOut)
                    .transition(.opacity)
            case .signedIn:
                PanelNavigator(model: model)
                    .transition(.opacity)
            }
        }
        .animation(Motion.navigation(), value: sessionKey)
        .toastHost(model.toast)
    }

    private var sessionKey: Int {
        switch model.session {
        case .signedOut: 0
        case .notAllowed: 1
        case .signedIn: 2
        }
    }
}
