import SwiftUI
import UIKit

/// The prototype's type ramp, in points at the default Dynamic Type size.
/// Each size scales with Dynamic Type relative to a text style, so the
/// layout keeps its proportions at the default sizes and grows sensibly.
enum TypeStyle {
    case display        // 30 bold, the new-thread headline
    case sum            // 52 semibold, what a thread has cost
    case place          // 24 medium, what the machine's side says of it
    case sheetTitle     // 22 bold
    case glance         // 20 semibold, the one line a Live Activity is read for
    case headline       // 17 regular, composer input; semibold for a card's or an empty state's title
    case body           // 16 regular, timeline text
    case rowTitle       // 15 medium
    case button         // 15 semibold
    case callout        // 14 medium
    case subtitle       // 13 regular
    case label          // 13 medium, section labels
    case caption        // 12 regular
    case mono           // 13 monospaced
    case monoSmall      // 11.5 monospaced
    case monoTiny       // 11 monospaced

    var size: CGFloat {
        switch self {
        case .display: 30
        case .sum: 52
        case .place: 24
        case .sheetTitle: 22
        case .glance: 20
        case .headline: 17
        case .body: 16
        case .rowTitle, .button: 15
        case .callout: 14
        case .subtitle, .label, .mono: 13
        case .caption: 12
        case .monoSmall: 11.5
        case .monoTiny: 11
        }
    }

    var weight: Font.Weight {
        switch self {
        case .display, .sheetTitle: .bold
        case .button, .glance, .sum: .semibold
        case .place, .rowTitle, .callout, .label: .medium
        default: .regular
        }
    }

    var design: Font.Design {
        switch self {
        case .mono, .monoSmall, .monoTiny: .monospaced
        default: .default
        }
    }

    var relativeTo: Font.TextStyle {
        switch self {
        case .display, .sum: .largeTitle
        case .place, .sheetTitle: .title2
        case .glance: .title3
        case .headline: .body
        case .body: .body
        case .rowTitle, .button: .subheadline
        case .callout: .callout
        case .subtitle, .label, .mono: .footnote
        case .caption, .monoSmall, .monoTiny: .caption
        }
    }

    /// Tracking the prototype applies to large titles (-0.02em).
    var tracking: CGFloat {
        switch self {
        case .display: -0.6
        case .place, .sheetTitle: -0.33
        case .glance: -0.45
        default: 0
        }
    }
}

/// The room added between the lines of words that wrap. Smaller words and
/// shorter texts take less.
enum Leading: CGFloat {
    /// A few small lines in a row or a log.
    case row = 2
    /// Sentences.
    case prose = 3
    /// A block of code in an answer.
    case code = 4
    /// The answer itself, read for minutes.
    case reading = 5
}

extension TypeStyle {
    /// The style for a UIKit view, which keeps to Dynamic Type as `type(_:)`
    /// does. `maximum` stops it growing where its line has a fixed height.
    func uiFont(weight: UIFont.Weight = .regular, maximum: CGFloat? = nil) -> UIFont {
        let font = UIFont.systemFont(ofSize: size, weight: weight), metrics = UIFontMetrics(forTextStyle: uiTextStyle)
        return maximum.map { metrics.scaledFont(for: font, maximumPointSize: $0) } ?? metrics.scaledFont(for: font)
    }

    private var uiTextStyle: UIFont.TextStyle {
        switch relativeTo {
        case .largeTitle: .largeTitle
        case .title2: .title2
        case .title3: .title3
        case .subheadline: .subheadline
        case .callout: .callout
        case .footnote: .footnote
        case .caption: .caption1
        default: .body
        }
    }
}

private struct ScaledFont: ViewModifier {
    @ScaledMetric private var size: CGFloat
    private let weight: Font.Weight
    private let design: Font.Design
    private let tracking: CGFloat

    init(style: TypeStyle, weight: Font.Weight?) {
        _size = ScaledMetric(wrappedValue: style.size, relativeTo: style.relativeTo)
        self.weight = weight ?? style.weight
        self.design = style.design
        self.tracking = style.tracking
    }

    func body(content: Content) -> some View {
        content
            .font(.system(size: size, weight: weight, design: design))
            .tracking(tracking)
    }
}

extension View {
    /// Applies one of the app's type styles. The weight may be overridden;
    /// the size may not: a size that is not on the ramp is a new style.
    func type(_ style: TypeStyle, weight: Font.Weight? = nil) -> some View {
        modifier(ScaledFont(style: style, weight: weight))
    }

    /// The same for words that may run over more than one line.
    func type(_ style: TypeStyle, weight: Font.Weight? = nil, leading: Leading) -> some View {
        type(style, weight: weight).lineSpacing(leading.rawValue)
    }
}

/// The sizes a symbol is drawn at. Like the type ramp, there are no others.
enum IconSize {
    /// Chevrons and marks beside small text.
    case micro
    /// Glyphs inside chips, rows and small controls.
    case small
    /// Glyphs that are a control by themselves (header buttons).
    case medium
    /// A card's thumbnail glyph.
    case large
    /// An empty state's mark.
    case hero

    var points: CGFloat {
        switch self {
        case .micro: 10
        case .small: 13
        case .medium: 16
        case .large: 20
        case .hero: 28
        }
    }

    var weight: Font.Weight {
        switch self {
        case .micro, .small, .medium: .semibold
        case .large: .medium
        case .hero: .light
        }
    }
}

extension View {
    /// Draws a symbol at one of the app's icon sizes.
    func icon(_ size: IconSize, weight: Font.Weight? = nil) -> some View {
        font(.system(size: size.points, weight: weight ?? size.weight))
    }
}

extension View {
    /// The text sizes the app lays out for. A system sheet is its own
    /// presentation and does not take the window's limit, so the window
    /// and every sheet apply this one.
    func appTextSizes() -> some View {
        dynamicTypeSize(...DynamicTypeSize.xxxLarge)
    }
}
