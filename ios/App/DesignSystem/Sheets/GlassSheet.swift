import SwiftUI

extension View {
    /// Words on this page, which goes out of focus where it stands: first
    /// the page, then the words. They are pulled down to leave.
    ///
    /// The item can become another while it is up: then only the words
    /// change. It closes with `leave` from the environment, or as the item
    /// becomes nil.
    func glassSheet<Item: Identifiable>(
        _ item: Binding<Item?>, look: BackdropView.Look = .even, @ViewBuilder page: @escaping (Item) -> some View
    ) -> some View {
        modifier(GlassSheet(item: item, look: look, page: page))
    }

    /// The same for one page that is there or not.
    func glassSheet(
        isPresented: Binding<Bool>, look: BackdropView.Look = .even, @ViewBuilder page: @escaping () -> some View
    ) -> some View {
        glassSheet(
            Binding(get: { isPresented.wrappedValue ? OnePage() : nil }, set: { isPresented.wrappedValue = $0 != nil }),
            look: look
        ) { _ in page() }
    }

    /// A page with a bar of its own on a glass sheet: the way out is at
    /// the bar's end.
    func leaves() -> some View { modifier(LeaveButton()) }

    /// Neither a pull nor VoiceOver's escape takes the glass sheet away,
    /// while what was typed on it is being sent.
    func staysUp(_ stays: Bool) -> some View { modifier(StaysUp(stays: stays)) }
}

extension EnvironmentValues {
    /// Closes the glass sheet this is on.
    @Entry var leave = LeaveSheet()
}

struct LeaveSheet: Equatable {
    /// The sheet it closes: one can stand on another.
    fileprivate var sheet: UUID?
    fileprivate var act: () -> Void = {}
    fileprivate var hold: (Bool) -> Void = { _ in }

    func callAsFunction() { act() }

    /// A sheet closes the same way for as long as it is up.
    static func == (a: LeaveSheet, b: LeaveSheet) -> Bool { a.sheet == b.sheet }
}

private struct OnePage: Identifiable {
    let id = 0
}

private struct LeaveButton: ViewModifier {
    @Environment(\.leave) private var leave

    func body(content: Content) -> some View {
        content
            .containerBackground(.clear, for: .navigation)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) { Button(role: .close) { leave() } }
            }
    }
}

private struct StaysUp: ViewModifier {
    let stays: Bool
    @Environment(\.leave) private var leave

    func body(content: Content) -> some View {
        content
            .onChange(of: stays, initial: true) { _, stays in leave.hold(stays) }
            .onDisappear { leave.hold(false) }
    }
}

private struct GlassSheet<Item: Identifiable, Page: View>: ViewModifier {
    @Binding var item: Item?
    let look: BackdropView.Look
    let page: (Item) -> Page
    /// What is up, until it is out of sight.
    @State private var shown: Item?

    func body(content: Content) -> some View {
        content
            .fullScreenCover(
                isPresented: Binding(get: { shown != nil }, set: { if !$0 { (shown, item) = (nil, nil) } })
            ) {
                GlassPage(isOpen: item != nil, look: look, leave: { item = nil }, gone: { show(nil) }) {
                    if let up = item ?? shown {
                        PageSwap(up.id) { page(up) }
                    }
                }
            }
            .onChange(of: item?.id, initial: true) { _, id in
                if id != nil { show(item) }
            }
    }

    /// The system's own way in and out is a panel sliding up.
    private func show(_ next: Item?) {
        var plain = Transaction()
        plain.disablesAnimations = true
        withTransaction(plain) { shown = next }
    }
}

private struct GlassPage<Page: View>: View {
    let isOpen: Bool
    let look: BackdropView.Look
    let leave: () -> Void
    let gone: () -> Void
    @ViewBuilder let page: Page

    @State private var haze: CGFloat = 0
    @State private var words: CGFloat = 0
    @State private var rise: CGFloat = GlassMotion.rise
    /// How far the finger has pulled it.
    @State private var pull: CGFloat = 0
    @State private var isHeld = false
    @State private var id = UUID()
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let left = 1 - min(1, pull / GlassMotion.reach)
        ZStack {
            Mist(open: haze * left, look: look).ignoresSafeArea()
            ZStack { page }
                .opacity(words * left)
                .offset(y: reduceMotion ? 0 : rise + pull)
        }
        .allowsHitTesting(isOpen)
        .gesture(VerticalPan(leaves: true, isOn: !isHeld, changed: { pull = max(0, $0) }, ended: release))
        .environment(\.leave, LeaveSheet(sheet: id, act: leave, hold: { isHeld = $0 }))
        .accessibilityAction(.escape) { if !isHeld { leave() } }
        .appTextSizes()
        .presentationBackground(.clear)
        .onAppear { go(isOpen) }
        .onChange(of: isOpen) { _, open in go(open) }
    }

    private func go(_ open: Bool) {
        if open { pull = 0 }
        withAnimation(open ? GlassMotion.words : GlassMotion.wordsOut) { words = open ? 1 : 0 }
        withAnimation(open ? GlassMotion.up : GlassMotion.wordsOut) { rise = open ? 0 : GlassMotion.rise }
        withAnimation(GlassMotion.haze) {
            haze = open ? 1 : 0
        } completion: {
            if !isOpen { gone() }
        }
    }

    private func release(_ distance: CGFloat, _ speed: CGFloat) {
        if distance + speed * 0.15 > GlassMotion.reach / 2 {
            leave()
        } else {
            withAnimation(.spring(Motion.grow)) { pull = 0 }
        }
    }
}

/// First the page goes out of focus, then come the words that stand on it.
enum GlassMotion {
    static let haze: Animation = .easeOut(duration: 0.36)
    static let words: Animation = .easeOut(duration: 0.26).delay(0.2)
    static let up: Animation = Motion.navigation(duration: 0.55).delay(0.06)
    static let wordsOut: Animation = .easeIn(duration: 0.16)
    static let rise: CGFloat = 26
    /// Pulled this far, nothing of it is left.
    static let reach: CGFloat = 320
}
