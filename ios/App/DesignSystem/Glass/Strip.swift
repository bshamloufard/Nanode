import CoreGraphics
import Foundation

/// An image one pixel thick that says how something changes across the
/// width or, upright, down the height. The machine's glass draws two with
/// every frame that its rows move, so each is written straight into the
/// memory the image keeps.
nonisolated enum Strip {
    /// `value` gives a grey and its opacity at `x`, 0...1 along. The grey is premultiplied.
    static func image(
        length: Int = 128, isUpright: Bool = false, _ value: (_ x: CGFloat) -> (grey: CGFloat, alpha: CGFloat)
    ) -> CGImage? {
        let length = max(2, length)
        var pixels = Data(count: length * 4)
        pixels.withUnsafeMutableBytes { bytes in
            for i in 0..<length { write(value(CGFloat(i) / CGFloat(length - 1)), at: i, in: bytes) }
        }
        return image(pixels, isUpright: isUpright)
    }

    /// The two strips of a pane of glass that changes down its height, in
    /// one pass: how much of the blur there is on each line, and how much of
    /// the veil over it, which is a grey of `density` where it is whole.
    static func glass(
        height: CGFloat, grey: CGFloat, density: CGFloat, _ line: (_ y: CGFloat) -> (blur: CGFloat, veil: CGFloat)
    ) -> (blur: CGImage?, veil: CGImage?) {
        let length = max(2, Int(height))
        var blur = Data(count: length * 4), veil = blur
        blur.withUnsafeMutableBytes { blur in
            veil.withUnsafeMutableBytes { veil in
                for i in 0..<length {
                    let soft = line(CGFloat(i) / CGFloat(length - 1) * height), cover = density * soft.veil
                    write((0, soft.blur), at: i, in: blur)
                    write((grey * cover, cover), at: i, in: veil)
                }
            }
        }
        return (image(blur, isUpright: true), image(veil, isUpright: true))
    }

    private static func write(
        _ level: (grey: CGFloat, alpha: CGFloat), at i: Int, in bytes: UnsafeMutableRawBufferPointer
    ) {
        let grey = UInt8((level.grey * 255).rounded())
        (bytes[i * 4], bytes[i * 4 + 1], bytes[i * 4 + 2]) = (grey, grey, grey)
        bytes[i * 4 + 3] = UInt8((level.alpha * 255).rounded())
    }

    private static func image(_ pixels: Data, isUpright: Bool) -> CGImage? {
        let length = pixels.count / 4, width = isUpright ? 1 : length
        guard let data = CGDataProvider(data: pixels as CFData) else { return nil }
        return CGImage(
            width: width, height: isUpright ? length : 1, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
            space: space, bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
            provider: data, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
    }

    private static let space = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
}
