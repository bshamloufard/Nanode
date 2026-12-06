import SwiftUI

/// One thread: the floating header, the timeline, the status pill, the
/// composer and the decision sheet.
struct ThreadView: View {
    let state: ThreadScreenState
    let actions: ThreadActions
    let workspace: WorkspaceActions
    let openSidebar: () -> Void
    let openMachine: () -> Void
    @Binding var sheetUp: Bool

    @State private var presentedApprovalID: String?
    /// A tapped link, shown before it opens outside the app.
    @State private var pendingLink: String?
    @State private var focusComposer = false
    @State private var workspaceMode: WorkspaceMode?
    @Environment(\.openURL) private var systemOpenURL
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// The approval the sheet shows: the pending one, or (once decided) the
    /// same approval as it now stands in the timeline.
    private var presentedApproval: ApprovalState? {
        guard let id = presentedApprovalID else { return nil }
        if let p = state.pendingApproval, p.id == id { return p }
        for entry in state.entries.reversed() {
            if case .approval(let a) = entry, a.id == id { return a }
        }
        return nil
    }

    var body: some View {
        ZStack {
            TimelineList(
                entries: state.entries,
                hasOlder: state.hasOlder,
                isLoadingOlder: state.isLoadingOlder,
                handlers: TimelineHandlers(
                    decide: { id, approve in actions.decide(id, approve) },
                    review: { id in present(id) },
                    openArtifact: { artifact in
                        if let link = artifact.link { pendingLink = link.absoluteString } else { actions.openArtifact(artifact.id) }
                    },
                    loadOlder: actions.loadOlder,
                    loadChanges: actions.loadChanges,
                    openChanges: { workspaceMode = .changes },
                    openTerminal: { id in
                        actions.openTerminal(id)
                        openMachine()
                    }
                )
            )
            .environment(\.openURL, OpenURLAction { url in
                // Text from the agent, tools and CI is data: no link opens by
                // itself. Show the full URL first; open outside the app on tap.
                pendingLink = url.absoluteString
                return .handled
            })
            .safeAreaInset(edge: .top, spacing: 0) { header }
            .safeAreaInset(edge: .bottom, spacing: 0) { bottomBar }

            if state.machine.status == .agentDriving && !sheetUp {
                EdgeHint()
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .trailing)
                    .padding(.trailing, Spacing.xs)
                    .offset(y: -30)
                    .transition(.opacity)
            }
        }
        .bottomSheet(isPresented: presentedApproval != nil, dismiss: dismissSheet) {
            if let approval = presentedApproval {
                DecisionSheet(
                    approval: approval,
                    decide: { approve in
                        actions.decide(approval.id, approve)
                        dismissSheet()
                    },
                    takeOver: {
                        dismissSheet()
                        openMachine()
                    },
                    replyInstead: {
                        dismissSheet()
                        focusComposer = true
                    },
                    dismiss: dismissSheet
                )
            }
        }
        .animation(Motion.tone, value: state.machine.status == .agentDriving)
        // An approval that was already waiting does not spring up when the
        // thread opens; the pill's Review and the card open it.
        .onAppear {
            actions.markRead()
            if let mode = DemoLaunch.takeWorkspaceMode() { workspaceMode = mode }
        }
        .onChange(of: state.entries.count) { _, _ in actions.markRead() }
        .onChange(of: state.pendingApproval?.id) { old, new in
            // A decision that arrives while the thread is open springs up.
            if let new, new != old { present(new) }
        }
        .sheet(item: $workspaceMode) { mode in
            WorkspaceSheet(
                threadID: state.id, mode: mode,
                asleep: state.machine.status == .asleep || state.machine.status == .failed,
                actions: workspace)
        }
        .linkConfirmation($pendingLink) { url in systemOpenURL(url) }
    }

    private func present(_ approvalID: String) {
        withAnimation(Motion.arrive(reduced: reduceMotion)) {
            presentedApprovalID = approvalID
            sheetUp = true
        }
    }

    private func dismissSheet() {
        withAnimation(Motion.dismiss(reduced: reduceMotion)) {
            presentedApprovalID = nil
            sheetUp = false
        }
    }

    // MARK: Header

    private var header: some View {
        ScreenHeader(
            title: state.title, subtitle: subtitleText,
            subtitleColor: state.connection == .offline ? Palette.red : Palette.textTertiary,
            fades: true
        ) {
            IconButton(label: "Threads", action: openSidebar) { MenuGlyph() }
        } trailing: {
            WorkspaceButton(open: { workspaceMode = $0 })
            MachineButton(machine: state.machine, action: openMachine)
        }
    }

    private var subtitleText: String {
        switch state.connection {
        case .live: state.subtitle
        case .connecting: "Connecting…"
        case .offline: "Offline"
        }
    }

    // MARK: Pill and composer

    private var bottomBar: some View {
        VStack(spacing: Spacing.s) {
            if let status = state.status {
                StatusPill(status: status, action: { action in
                    switch action {
                    case .stop: actions.abort()
                    case .review: if let id = state.pendingApproval?.id { present(id) }
                    }
                })
                .transition(.opacity.combined(with: .offset(y: Spacing.s)))
            }
            Composer(
                turnOpen: state.turnOpen,
                focusRequest: $focusComposer,
                send: { text, mode in actions.send(text, mode) }
            )
        }
        .floatingBarInset()
        .animation(Motion.arrive(reduced: reduceMotion), value: state.status)
    }
}

/// The header's workspace button: the files and the changes.
private struct WorkspaceButton: View {
    let open: (WorkspaceMode) -> Void

    var body: some View {
        Menu {
            Button("Files", systemImage: "folder") { open(.files) }
            Button("Changes", systemImage: "plusminus") { open(.changes) }
        } label: {
            Glyph("folder").iconControl(.glass)
        }
        .accessibilityLabel("Workspace")
    }
}

/// The header's machine button: a state dot and a display glyph.
private struct MachineButton: View {
    let machine: MachineState
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: Spacing.s) {
                StatusDot(color: machine.tone.color, pulsing: machine.pulsing)
                    .animation(Motion.tone, value: machine.tone)
                Glyph("display")
            }
            .headerPill()
        }
        .buttonStyle(.press(.icon))
        .accessibilityLabel("Machine, \(machine.statusText)")
    }
}
