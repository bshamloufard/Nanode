import UIKit
import Metal

/// Captures only the thread. The menu, system status bar and their hit targets stay live.
final class BackdropView: UIView {
    override class var layerClass: AnyClass { CAMetalLayer.self }
    private var surface: CAMetalLayer { layer as! CAMetalLayer }
    private let queue: MTLCommandQueue
    private let blurPipeline: MTLRenderPipelineState
    private let displayPipeline: MTLRenderPipelineState
    private var pyramid: MTLTexture?
    private var lastProgress: Float = -1

    init?(device: MTLDevice?) {
        guard let device,
              let queue = device.makeCommandQueue(),
              let library = device.makeDefaultLibrary() else { return nil }

        func pipeline(_ fragment: String) -> MTLRenderPipelineState? {
            let descriptor = MTLRenderPipelineDescriptor()
            descriptor.vertexFunction = library.makeFunction(name: "fullscreen")
            descriptor.fragmentFunction = library.makeFunction(name: fragment)
            descriptor.colorAttachments[0].pixelFormat = .bgra8Unorm
            return try? device.makeRenderPipelineState(descriptor: descriptor)
        }
        guard let blur = pipeline("gaussianLevel"), let display = pipeline("defocus") else { return nil }
        self.queue = queue
        blurPipeline = blur
        displayPipeline = display
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        isHidden = true
        surface.device = device
        surface.pixelFormat = .bgra8Unorm
        surface.isOpaque = true
        surface.presentsWithTransaction = true
        surface.colorspace = CGColorSpace(name: CGColorSpace.sRGB)
    }

    required init?(coder: NSCoder) { fatalError() }

    /// Invalidate on scroll, a change of content or a new viewport. Never capture per frame.
    func invalidate() {
        pyramid = nil
        lastProgress = -1
    }

    func prepare(thread: UIView) {
        if pyramid == nil { pyramid = capture(thread) }
    }

    private func capture(_ view: UIView) -> MTLTexture? {
        let scale = view.traitCollection.displayScale
        let width = Int((view.bounds.width * scale).rounded())
        let height = Int((view.bounds.height * scale).rounded())
        guard width > 0, height > 0 else { return nil }
        let desc = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm,
                                                            width: width, height: height, mipmapped: true)
        desc.usage = [.renderTarget, .shaderRead]
        desc.storageMode = .shared
        let rowBytes = (width * 4 + 63) & ~63
        let flags = CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.premultipliedFirst.rawValue
        guard let texture = queue.device.makeTexture(descriptor: desc),
              let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
              let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8,
                                      bytesPerRow: rowBytes, space: colorSpace, bitmapInfo: flags),
              let pixels = context.data, let commands = queue.makeCommandBuffer() else { return nil }

        context.translateBy(x: 0, y: CGFloat(height))
        context.scaleBy(x: scale, y: -scale)
        UIGraphicsPushContext(context)
        // A selection can replace every message in the same transaction that starts
        // closing. The previous presentation tree would capture the outgoing thread.
        view.drawHierarchy(in: view.bounds, afterScreenUpdates: true)
        UIGraphicsPopContext()
        texture.replace(region: MTLRegionMake2D(0, 0, width, height), mipmapLevel: 0,
                        withBytes: pixels, bytesPerRow: rowBytes)
        surface.drawableSize = CGSize(width: width, height: height)

        func level(_ index: Int) -> MTLTexture? {
            texture.makeTextureView(pixelFormat: texture.pixelFormat, textureType: .type2D,
                                    levels: index..<(index + 1), slices: 0..<1)
        }
        guard var input = level(0) else { return nil }
        for index in 1..<texture.mipmapLevelCount {
            guard let output = level(index),
                  let encoder = pass(commands, from: input, to: output, using: blurPipeline) else { return nil }
            encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
            encoder.endEncoding()
            input = output
        }
        commands.commit()
        return texture
    }

    private func pass(_ commands: MTLCommandBuffer, from input: MTLTexture, to output: MTLTexture,
                      using pipeline: MTLRenderPipelineState) -> MTLRenderCommandEncoder? {
        let descriptor = MTLRenderPassDescriptor()
        descriptor.colorAttachments[0].texture = output
        descriptor.colorAttachments[0].loadAction = .dontCare
        descriptor.colorAttachments[0].storeAction = .store
        guard let encoder = commands.makeRenderCommandEncoder(descriptor: descriptor) else { return nil }
        encoder.setRenderPipelineState(pipeline)
        encoder.setFragmentTexture(input, index: 0)
        return encoder
    }

    func draw(thread: UIView, progress: CGFloat) {
        var p = Float(progress)
        guard p > 0 else {
            isHidden = true
            lastProgress = -1
            return
        }
        guard lastProgress != p else { return }
        prepare(thread: thread)
        guard let texture = pyramid, let drawable = surface.nextDrawable(),
              let commands = queue.makeCommandBuffer(),
              let encoder = pass(commands, from: texture, to: drawable.texture,
                                 using: displayPipeline) else { return }
        encoder.setFragmentBytes(&p, length: MemoryLayout<Float>.size, index: 0)
        encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        encoder.endEncoding()
        commands.commit()
        commands.waitUntilScheduled()
        drawable.present()
        isHidden = false
        lastProgress = p
    }
}
