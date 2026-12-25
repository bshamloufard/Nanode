import SwiftUI
import Testing
import UIKit

/// Each value that got a name, against the number that stood in the screens
/// before it: a token that drifts from it changes how the app looks.
@MainActor
struct DesignTokenTests {
    @Test func spacing() {
        #expect(Spacing.snug == 6)
        #expect(Spacing.sm == 10)
        #expect(Spacing.ml == 14)
        // The sums that stood for them.
        #expect(Spacing.snug == Spacing.xs + Spacing.xxs)
        #expect(Spacing.snug == Spacing.s - Spacing.xxs)
        #expect(Spacing.sm == Spacing.s + Spacing.xxs)
        #expect(Spacing.sm == Spacing.m - Spacing.xxs)
        #expect(Spacing.ml == Spacing.m + Spacing.xxs)
    }

    @Test func sizes() {
        #expect(Layout.control == 36)
        #expect(Layout.barButton == 48)
        #expect(Layout.barButton / 2 == 24)
        #expect(Layout.choiceRow == 48)
        #expect(Layout.machineEdge == 28)
        #expect(Layout.machineTrailing == 24)
        #expect(Radius.sidebarRow == 15)
        #expect(Radius.pad == 34)
    }

    @Test func leading() {
        #expect(Leading.row.rawValue == 2)
        #expect(Leading.prose.rawValue == 3)
        #expect(Leading.code.rawValue == 4)
        #expect(Leading.reading.rawValue == 5)
    }

    @Test func colours() {
        #expect(Palette.pit == Color(red: 11 / 255, green: 11 / 255, blue: 12 / 255))
        #expect(Palette.padFill == Color.white.opacity(0.045))
        #expect(Palette.trough == Color.black.opacity(0.28))
        let glassGrey: CGFloat = 12 / 255
        #expect(Palette.glassGrey == glassGrey)
    }

    @Test func motion() {
        #expect(Motion.cover == .easeOut(duration: 0.1))
        #expect(Motion.leave == .easeOut(duration: 0.3))
        #expect(Motion.guardDelay == .milliseconds(500))
    }

    /// The UIKit fields and rows built their fonts by hand.
    @Test(arguments: [
        UIContentSizeCategory.extraSmall, .large, .extraExtraExtraLarge, .accessibilityExtraExtraExtraLarge,
    ])
    func uiFonts(size: UIContentSizeCategory) {
        UITraitCollection(preferredContentSizeCategory: size).performAsCurrent {
            func scaled(_ points: CGFloat, _ weight: UIFont.Weight, _ style: UIFont.TextStyle) -> (
                UIFont, UIFontMetrics
            ) {
                (.systemFont(ofSize: points, weight: weight), UIFontMetrics(forTextStyle: style))
            }
            let (body, bodyMetrics) = scaled(16, .regular, .body)
            #expect(TypeStyle.body.uiFont() == bodyMetrics.scaledFont(for: body))
            let (large, largeMetrics) = scaled(24, .medium, .title2)
            #expect(
                TypeStyle.place.uiFont(weight: .medium, maximum: 30)
                    == largeMetrics.scaledFont(for: large, maximumPointSize: 30))
            let (row, rowMetrics) = scaled(17, .medium, .body)
            #expect(
                TypeStyle.headline.uiFont(weight: .medium, maximum: 23)
                    == rowMetrics.scaledFont(for: row, maximumPointSize: 23))
            // The search field took the default metrics, which are the body's.
            #expect(
                TypeStyle.headline.uiFont(maximum: 23)
                    == UIFontMetrics.default.scaledFont(for: .systemFont(ofSize: 17), maximumPointSize: 23))
        }
    }
}
