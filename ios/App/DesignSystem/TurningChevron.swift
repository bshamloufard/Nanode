import SwiftUI

extension Text {
    /// The words with a chevron after the last of them, wherever they wrap.
    var withChevron: Text {
        let chevron = Text(Image(systemName: "chevron.right"))
            .font(.system(size: IconSize.micro.points, weight: .semibold))
            .foregroundStyle(Palette.textFaint)
            .customAttribute(TurningChevron.Mark())
        return Text("\(self)\u{A0}\u{A0}\(chevron)")
    }
}

/// Draws text with the chevron in it turned: to the right while what it
/// opens is closed, down once it is open.
struct TurningChevron: TextRenderer {
    struct Mark: TextAttribute {}

    /// 0 closed … 1 open.
    var turn: Double

    init(isOpen: Bool) { turn = isOpen ? 1 : 0 }

    var animatableData: Double {
        get { turn }
        set { turn = newValue }
    }

    func draw(layout: Text.Layout, in context: inout GraphicsContext) {
        for line in layout {
            for run in line {
                guard turn != 0, run[Mark.self] != nil else {
                    context.draw(run)
                    continue
                }
                let box = run.typographicBounds.rect
                var turned = context
                turned.translateBy(x: box.midX, y: box.midY)
                turned.rotate(by: .degrees(90 * turn))
                turned.translateBy(x: -box.midX, y: -box.midY)
                turned.draw(run)
            }
        }
    }
}
