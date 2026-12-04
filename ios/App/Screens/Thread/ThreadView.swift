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
    @State private var pendingLink: URL?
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
                        if let link = artifact.link { pendingLink = link } else { actions.openArtifact(artifact.id) }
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
                pendingLink = url
                return .handled
            })
            .safeAreaInset(edge: .top, spacing: 0) { header }
            .safeAreaInset(edge: .bottom, spacing: 0) { bottomBar }

            if state.machine.status == .agentDriving && !sheetUp {
                EdgeHint()
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .trailing)
                    .padding(.trailing, 5)
                    .offset(y: -30)
                    .transition(.opacity)
            }

            decisionSheet
        }
        .animation(.easeInOut(duration: 0.4), value: state.machine.status == .agentDriving)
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
        .confirmationDialog(
            "Open this link outside Nanode?",
            isPresented: Binding(get: { pendingLink != nil }, set: { if !$0 { pendingLink = nil } }),
            titleVisibility: .visible,
            presenting: pendingLink
        ) { url in
            if url.scheme == "https" || url.scheme == "http" {
                Button("Open in Safari") { systemOpenURL(url) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { url in
            Text(url.absoluteString)
        }
    }

    private func present(_ approvalID: String) {
        withAnimation(Motion.arrive(reduced: reduceMotion)) {
            presentedApprovalID = approvalID
            sheetUp = true
        }
    }

    private func dismissSheet() {
        withAnimation(Motion.navigation(reduced: reduceMotion, duration: 0.45)) {
            presentedApprovalID = nil
            sheetUp = false
        }
    }

    // MARK: Header

    private var header: some View {
        HStack(spacing: 10) {
            GlassIconButton(accessibilityLabel: "Threads", action: openSidebar) { MenuGlyph() }
            VStack(spacing: 3) {
                Text(state.title)
                    .type(.rowTitle, weight: .semibold)
                    .foregroundStyle(Palette.text)
                    .lineLimit(1)
                Text(subtitleText)
                    .type(.monoSmall)
                    .foregroundStyle(state.connection == .offline ? Palette.red.opacity(0.9) : Palette.text(0.45))
                    .lineLimit(1)
            }
            .frame(maxWidth: .infinity)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            WorkspaceButton(open: { workspaceMode = $0 })
            MachineButton(machine: state.machine, action: openMachine)
        }
        .padding(.horizontal, 16)
        .padding(.top, 4)
        .padding(.bottom, 8)
        .background(alignment: .bottom) {
            // Scrolled content fades out under the status bar and the header.
            // Opaque behind the title, so a long message scrolling under it
            // cannot be read through it.
            TopFade(height: 190, solid: 0.7).offset(y: 44)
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
        VStack(spacing: 10) {
            if let status = state.status {
                StatusPill(status: status, action: { action in
                    switch action {
                    case .stop: actions.abort()
                    case .review: if let id = state.pendingApproval?.id { present(id) }
                    }
                })
                .transition(.opacity.combined(with: .offset(y: 8)))
            }
            Composer(
                turnOpen: state.turnOpen,
                focusRequest: $focusComposer,
                send: { text, mode in actions.send(text, mode) }
            )
        }
        .padding(.horizontal, 10)
        .padding(.bottom, 4)
        .animation(Motion.arrive(reduced: reduceMotion), value: state.status)
    }

    // MARK: Decision sheet

    @ViewBuilder
    private var decisionSheet: some View {
        ZStack(alignment: .bottom) {
            if presentedApprovalID != nil {
                Color.black.opacity(0.45)
                    .ignoresSafeArea()
                    .onTapGesture(perform: dismissSheet)
                    .transition(.opacity)
                    .accessibilityLabel("Close")
                    .accessibilityAddTraits(.isButton)
            }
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
                .padding(.horizontal, 8)
                .padding(.bottom, 8)
                .transition(.move(edge: .bottom).combined(with: .offset(y: 40)))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
        .ignoresSafeArea(edges: .bottom)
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
            Image(systemName: "folder")
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(Palette.text)
                .frame(width: 44, height: 44)
                .glassEffect(.regular.interactive(), in: .circle)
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
            HStack(spacing: 7) {
                StatusDot(color: machine.tone.color, size: 7, pulsing: machine.pulsing)
                    .animation(.easeInOut(duration: 0.6), value: machine.tone)
                Image(systemName: "display")
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(Palette.text)
            }
            .padding(.horizontal, 14)
            .frame(height: 44)
            .glassEffect(.regular.interactive(), in: .capsule)
        }
        .buttonStyle(.press(0.9))
        .accessibilityLabel("Machine, \(machine.statusText)")
    }
}
