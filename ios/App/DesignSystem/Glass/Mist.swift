import SwiftUI
import UIKit

/// ``BackdropView`` for SwiftUI, which may animate how far it has come.
struct Mist: View, Animatable {
    var open: CGFloat
    var look = BackdropView.Look.even

    var animatableData: CGFloat {
        get { open }
        set { open = newValue }
    }

    var body: some View { Layer(open: open, look: look) }

    private struct Layer: UIViewRepresentable {
        let open: CGFloat
        let look: BackdropView.Look

        func makeUIView(context: Context) -> BackdropView { BackdropView(look) }
        func updateUIView(_ view: BackdropView, context: Context) { view.progress = open.unit }
    }
}
