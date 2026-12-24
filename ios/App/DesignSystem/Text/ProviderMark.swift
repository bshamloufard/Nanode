import NanodeProto
import SwiftUI

/// A model provider's own mark, as its maker issues it, beside the
/// provider's name (docs/ios/colour.md, exception 7). Claude's spark is
/// in the one colour Anthropic issues it in; OpenAI's Blossom has no
/// colour of its own, so it is drawn in the text's.
///
/// The files: the Claude spark from Simple Icons (CC0, the press kit's
/// geometry); the Blossom cut, unchanged, from OpenAI's own
/// Blossom_Light.svg (openai.com/brand). Both are their makers'
/// trademarks, shown only to name the provider.
struct ProviderMark: View {
    let provider: ModelProvider
    var size: CGFloat = 20

    var body: some View {
        image
            .scaledToFit()
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }

    @ViewBuilder
    private var image: some View {
        switch provider {
        case .anthropic:
            Image("ProviderClaude").resizable()
        case .openai:
            Image("ProviderOpenAI").resizable().renderingMode(.template)
                .foregroundStyle(Palette.textStrong)
        default:
            Image(systemName: "circle.dashed").resizable()
                .foregroundStyle(Palette.textTertiary)
        }
    }
}
