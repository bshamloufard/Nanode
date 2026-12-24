import SwiftUI

/// An image one pixel thick that says how something changes across the
/// width or, upright, down the height.
enum Strip {
    /// `value` gives a grey and its opacity at `x`, 0...1 along. The grey is premultiplied.
    static func image(
        length: Int = 128, isUpright: Bool = false, _ value: (_ x: CGFloat) -> (grey: CGFloat, alpha: CGFloat)
    ) -> CGImage? {
        let length = max(2, length), width = isUpright ? 1 : length
        var pixels = [UInt8](repeating: 0, count: length * 4)
        for i in 0..<length {
            let (grey, alpha) = value(CGFloat(i) / CGFloat(length - 1))
            let g = UInt8((grey * 255).rounded())
            pixels.replaceSubrange(i * 4..<i * 4 + 4, with: [g, g, g, UInt8((alpha * 255).rounded())])
        }
        guard let data = CGDataProvider(data: Data(pixels) as CFData) else { return nil }
        return CGImage(
            width: width, height: isUpright ? length : 1, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
            space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
            provider: data, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
    }
}
