import SwiftUI

/// What the demo's launch arguments ask of the screens (sample code only).
enum DemoLaunch {
    private static var scene: String? {
        let arguments = ProcessInfo.processInfo.arguments
        guard let i = arguments.firstIndex(of: "-demoScene"), arguments.indices.contains(i + 1) else { return nil }
        return arguments[i + 1]
    }

    /// `-demoScene machine` and `-demoScene machine-control` open the
    /// machine panel at launch.
    static var opensMachine: Bool {
        #if DEBUG
        scene?.hasPrefix("machine") == true || scene == "terminal"
        #else
        false
        #endif
    }

    /// `-demoScene settings | github | secrets | delete-account` (or, live,
    /// `-devSettings` with the same names) open Settings at launch.
    static var settings: (open: Bool, page: SettingsPage?) {
        #if DEBUG
        // The live app too, for checks on the stack: `-devSettings <page>`.
        let arguments = ProcessInfo.processInfo.arguments
        let dev = arguments.firstIndex(of: "-devSettings").flatMap { arguments.indices.contains($0 + 1) ? arguments[$0 + 1] : nil }
        switch dev ?? scene {
        case "settings": return (true, nil)
        case "github": return (true, .github)
        case "secrets": return (true, .secrets)
        case "delete-account": return (true, .deleteAccount)
        default: return (false, nil)
        }
        #else
        return (false, nil)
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
/// window and a terminal, and the cursor of whoever drives ("Agent" in blue,
/// "You" in amber). No network and no web view.
struct SampleMachineScreen: View {
    let inControl: Bool
    @State private var cursor = CGPoint(x: 0.62, y: 0.36)
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private static let path: [CGPoint] = [
        CGPoint(x: 0.62, y: 0.36), CGPoint(x: 0.70, y: 0.56), CGPoint(x: 0.40, y: 0.82), CGPoint(x: 0.58, y: 0.44),
    ]

    var body: some View {
        GeometryReader { geo in
            let w = geo.size.width, h = geo.size.height
            ZStack(alignment: .topLeading) {
                Color(hex: 0xDCDCE1)
                // The top bar.
                HStack {
                    Text("Activities")
                    Spacer()
                    Text("14:02")
                }
                .font(.system(size: 8, weight: .medium))
                .foregroundStyle(.white.opacity(0.7))
                .padding(.horizontal, 8)
                .frame(height: 16)
                .background(Color(hex: 0x2A2A2E))

                browser
                    .frame(width: w * 0.6, height: h - 34)
                    .offset(x: 10, y: 24)
                terminal
                    .frame(width: w * 0.4 - 30, height: h - 34)
                    .offset(x: w * 0.6 + 20, y: 24)

                SampleCursor(label: inControl ? "You" : "Agent", color: inControl ? Tone.user.color : Tone.agent.color)
                    .offset(x: cursor.x * w, y: cursor.y * h)
            }
            .clipped()
        }
        .task(id: inControl) {
            guard !inControl, !reduceMotion else { return }
            var i = 0
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(1.7))
                i = (i + 1) % Self.path.count
                withAnimation(.timingCurve(0.65, 0, 0.35, 1, duration: 1.1)) { cursor = Self.path[i] }
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Sample screen: a browser showing a cart, and a terminal")
    }

    private var browser: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("localhost:3000/checkout")
                .font(.system(size: 7, design: .monospaced))
                .foregroundStyle(Color(hex: 0x666666))
                .padding(.horizontal, 5)
                .frame(maxWidth: .infinity, alignment: .leading)
                .frame(height: 11)
                .background(.white, in: .rect(cornerRadius: 3))
                .padding(4)
                .background(Color(hex: 0xEFEFF2))
            VStack(alignment: .leading, spacing: 7) {
                Text("Your cart").font(.system(size: 10, weight: .bold))
                row("Trail runner, size 10", "$64.00")
                row("Merino socks ×2", "$20.00")
                Rectangle().fill(Color(hex: 0xEBEBEF)).frame(height: 1)
                HStack {
                    Text("Total").font(.system(size: 10, weight: .bold))
                    Spacer()
                    Text("$75.60").font(.system(size: 10, weight: .bold)).foregroundStyle(Color(hex: 0x1E7A45))
                }
            }
            .foregroundStyle(Color(hex: 0x1A1A1C))
            .padding(10)
            Spacer(minLength: 0)
        }
        .background(.white, in: .rect(cornerRadius: 7))
        .shadow(color: .black.opacity(0.15), radius: 7, y: 4)
    }

    private func row(_ a: String, _ b: String) -> some View {
        HStack {
            Text(a)
            Spacer()
            Text(b)
        }
        .font(.system(size: 8))
    }

    private var terminal: some View {
        VStack(alignment: .leading, spacing: 2) {
            Spacer(minLength: 0)
            Group {
                Text("$ pnpm test:e2e --project=webkit").foregroundStyle(Palette.text)
                Text("  ✓ cart.spec.ts:12 adds item").foregroundStyle(Tone.done.color)
                Text("  ✓ cart.spec.ts:31 promo total").foregroundStyle(Tone.done.color)
                Text("  20 passed (39s)").foregroundStyle(Tone.done.color)
            }
            .font(.system(size: 6.5, design: .monospaced))
            .lineLimit(1)
        }
        .padding(7)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(hex: 0x121214), in: .rect(cornerRadius: 7))
    }
}

private struct SampleCursor: View {
    let label: String
    let color: Color

    var body: some View {
        ZStack(alignment: .topLeading) {
            Image(systemName: "location.north.fill")
                .font(.system(size: 13))
                .foregroundStyle(color)
                .rotationEffect(.degrees(-28))
                .shadow(color: .black.opacity(0.4), radius: 1.5, y: 1)
            Text(label)
                .font(.system(size: 8, weight: .bold))
                .foregroundStyle(Palette.onPrimary)
                .padding(.horizontal, 6)
                .frame(height: 14)
                .background(color, in: .capsule)
                .offset(x: 12, y: 12)
        }
        .animation(.easeInOut(duration: 0.4), value: label)
    }
}
