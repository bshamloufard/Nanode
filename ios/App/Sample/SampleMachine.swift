import NanodeProto
import SwiftUI

/// What the demo's launch arguments ask of the screens (sample code only).
enum DemoLaunch {
    static var scene: String? {
        let arguments = ProcessInfo.processInfo.arguments
        guard let i = arguments.firstIndex(of: "-demoScene"), arguments.indices.contains(i + 1) else { return nil }
        return arguments[i + 1]
    }

    /// `-demoScene machine` and `-demoScene machine-control` open the
    /// machine panel at launch.
    static var opensMachine: Bool {
        #if DEBUG
        scene?.hasPrefix("machine") == true
        #else
        false
        #endif
    }

    /// `-demoScene settings | claude | models-plan | openai | machines | usage | notifications |
    /// security | secrets | delete-account` (or, live,
    /// `-devSettings` with the same names) open Settings at launch.
    static var settings: (open: Bool, page: SettingsPage?) {
        #if DEBUG
        // The live app too, for checks on the stack: `-devSettings <page>`.
        let arguments = ProcessInfo.processInfo.arguments
        let dev = arguments.firstIndex(of: "-devSettings").flatMap { arguments.indices.contains($0 + 1) ? arguments[$0 + 1] : nil }
        switch dev ?? scene {
        case "settings": return (true, nil)
        case "claude", "models", "models-plan": return (true, .provider(.anthropic))
        case "openai": return (true, .provider(.openai))
        case "machines": return (true, .machines)
        case "usage", "spending": return (true, .usage)
        case "notifications": return (true, .notifications)
        case "security": return (true, .security)
        case "secrets": return (true, .secrets)
        case "delete-account": return (true, .deleteAccount)
        default: return (false, nil)
        }
        #else
        return (false, nil)
        #endif
    }

    /// `-demoScene github` opens the new-thread screen's GitHub sheet.
    static var opensGitHub: Bool {
        #if DEBUG
        scene == "github"
        #else
        false
        #endif
    }

    /// `-demoScene files | diff` open the thread's workspace at launch, once.
    @MainActor static func takeWorkspaceMode() -> WorkspaceMode? {
        #if DEBUG
        guard !workspaceTaken else { return nil }
        workspaceTaken = true
        switch scene {
        case "files": return .files
        case "diff": return .changes
        default: return nil
        }
        #else
        return nil
        #endif
    }

    @MainActor private static var workspaceTaken = false

    /// `-demoScene task-output | tasks-list` open the Tasks sheet at launch, once.
    @MainActor static func takeTasksRoute() -> TasksRoute? {
        #if DEBUG
        guard !tasksTaken else { return nil }
        tasksTaken = true
        switch scene {
        case "task-output": return .output(taskID: SampleBackground.e2eTaskID)
        case "tasks-list": return .list
        default: return nil
        }
        #else
        return nil
        #endif
    }

    @MainActor private static var tasksTaken = false

    /// `-demoScene agent-sheet` opens a subagent's sheet at launch, once.
    @MainActor static func takeAgentSheet() -> String? {
        #if DEBUG
        guard !agentTaken else { return nil }
        agentTaken = true
        return scene == "agent-sheet" ? SampleBackground.sheetAgentID : nil
        #else
        return nil
        #endif
    }

    @MainActor private static var agentTaken = false

    /// `-demoScene terminal` opens the terminal sheet at launch, once.
    @MainActor static func takeTerminal() -> Bool {
        #if DEBUG
        guard !terminalTaken else { return false }
        terminalTaken = true
        return scene == "terminal"
        #else
        return false
        #endif
    }

    @MainActor private static var terminalTaken = false

    /// `-demoSheet machine` opens the thread's machine sheet at launch,
    /// once, over whichever scene.
    @MainActor static func takeMachineSheet() -> Bool {
        #if DEBUG
        guard !machineSheetTaken else { return false }
        machineSheetTaken = true
        let arguments = ProcessInfo.processInfo.arguments
        guard let i = arguments.firstIndex(of: "-demoSheet"), arguments.indices.contains(i + 1) else { return false }
        return arguments[i + 1] == "machine"
        #else
        return false
        #endif
    }

    @MainActor private static var machineSheetTaken = false
}

/// The demo's stand-in for the live view: a drawn desktop with a browser
/// window and a terminal. No network and no web view. Everything is sized
/// from its width, so the camera can show it at any zoom.
struct SampleMachineScreen: View {
    var body: some View {
        GeometryReader { geo in
            let w = geo.size.width, h = geo.size.height
            // Drawn for a 362 pt wide frame; `u` is that drawing's point.
            let u = w / 362
            ZStack(alignment: .topLeading) {
                Color(hex: 0xDCDCE1)
                // The top bar.
                HStack {
                    Text("Activities")
                    Spacer()
                    Text("14:02")
                }
                .font(.system(size: 8 * u, weight: .medium))
                .foregroundStyle(.white.opacity(0.7))
                .padding(.horizontal, 8 * u)
                .frame(height: 16 * u)
                .background(Color(hex: 0x2A2A2E))

                browser(u)
                    .frame(width: w * 0.6, height: h - 34 * u)
                    .offset(x: 10 * u, y: 24 * u)
                terminal(u)
                    .frame(width: w * 0.4 - 30 * u, height: h - 34 * u)
                    .offset(x: w * 0.6 + 20 * u, y: 24 * u)
            }
            .clipped()
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Sample screen: a browser showing a cart, and a terminal")
    }

    private func browser(_ u: CGFloat) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("localhost:3000/checkout")
                .font(.system(size: 7 * u, design: .monospaced))
                .foregroundStyle(Color(hex: 0x666666))
                .padding(.horizontal, 5 * u)
                .frame(maxWidth: .infinity, alignment: .leading)
                .frame(height: 11 * u)
                .background(.white, in: .rect(cornerRadius: 3 * u))
                .padding(4 * u)
                .background(Color(hex: 0xEFEFF2))
            VStack(alignment: .leading, spacing: 7 * u) {
                Text("Your cart").font(.system(size: 10 * u, weight: .bold))
                row("Trail runner, size 10", "$64.00", u)
                row("Merino socks ×2", "$20.00", u)
                Rectangle().fill(Color(hex: 0xEBEBEF)).frame(height: u)
                HStack {
                    Text("Total").font(.system(size: 10 * u, weight: .bold))
                    Spacer()
                    Text("$75.60").font(.system(size: 10 * u, weight: .bold)).foregroundStyle(Color(hex: 0x1E7A45))
                }
            }
            .foregroundStyle(Color(hex: 0x1A1A1C))
            .padding(10 * u)
            Spacer(minLength: 0)
        }
        .background(.white, in: .rect(cornerRadius: 7 * u))
        .shadow(color: .black.opacity(0.15), radius: 7 * u, y: 4 * u)
    }

    private func row(_ a: String, _ b: String, _ u: CGFloat) -> some View {
        HStack {
            Text(a)
            Spacer()
            Text(b)
        }
        .font(.system(size: 8 * u))
    }

    private func terminal(_ u: CGFloat) -> some View {
        VStack(alignment: .leading, spacing: 2 * u) {
            Spacer(minLength: 0)
            Group {
                Text("$ pnpm test:e2e --project=webkit").foregroundStyle(Palette.text)
                Text("  ✓ cart.spec.ts:12 adds item").foregroundStyle(Tone.done.color)
                Text("  ✓ cart.spec.ts:31 promo total").foregroundStyle(Tone.done.color)
                Text("  20 passed (39s)").foregroundStyle(Tone.done.color)
            }
            .font(.system(size: 6.5 * u, design: .monospaced))
            .lineLimit(1)
        }
        .padding(7 * u)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(hex: 0x121214), in: .rect(cornerRadius: 7 * u))
    }
}
