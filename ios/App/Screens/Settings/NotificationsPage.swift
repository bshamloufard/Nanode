import SwiftUI
import UIKit

struct NotificationsPage: View {
    let state: SettingsState
    let actions: SettingsActions

    var body: some View {
        SettingsPageScroll(title: "Notifications") { _ in
            SettingsSection(footer: permissionFooter) {
                permissionRow
            }
            if let values = state.values {
                SettingsSection(title: "Tell me when", footer: "These apply to every device you sign in on.") {
                    SettingsToggleRow(label: "A turn ends", isOn: values.notifyTurnDone) {
                        actions.change(.notifyTurnDone($0))
                    }
                    SettingsToggleRow(label: "The agent needs a decision", isOn: values.notifyNeedsInput) {
                        actions.change(.notifyNeedsInput($0))
                    }
                    SettingsToggleRow(label: "A video or pull request is ready", isOn: values.notifyArtifact) {
                        actions.change(.notifyArtifact($0))
                    }
                }
            } else {
                SettingsLoading()
            }
        }
        .onAppear(perform: actions.refreshNotifications)
    }

    private var permissionFooter: String? {
        switch state.notifications {
        case .denied: "Notifications are off for Nanode in the system's settings, so none arrive on this phone."
        case .notAsked: "Nanode asks to notify you when you first send a message."
        default: nil
        }
    }

    @ViewBuilder
    private var permissionRow: some View {
        HStack {
            RowLabel("On this phone")
            Spacer()
            switch state.notifications {
            case .allowed:
                RowLabel("Allowed", color: Palette.textSecondary)
            case .denied:
                Button("Open Settings") {
                    if let url = URL(string: UIApplication.openNotificationSettingsURLString) {
                        UIApplication.shared.open(url)
                    }
                }
                .buttonStyle(.action(.secondary, size: .small))
            case .notAsked:
                Button("Allow", action: actions.requestNotifications)
                    .buttonStyle(.action(.secondary, size: .small))
            case .unknown:
                Spinner(.mini)
            }
        }
        .listRow()
    }
}
