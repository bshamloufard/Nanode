import CoreGraphics
import Foundation
import Metal
import QuartzCore
import os
import simd

/// Draws a status mark's pose with Metal: the prototype's own shader, a
/// depth buffer (blocks pass through one another during a morph) and 4×
/// multisampling, in one instanced draw of at most six cubes.
///
/// Two targets, one encoder: a moving mark's drawable, each frame
/// (`encode(_:into:commandBuffer:)`), and a still frame's image, drawn once
/// and shared by every mark showing it (`still(_:helpers:loop:slot:pixels:)`).
@MainActor
final class StatusMarkRenderer {
    /// Nil only where the device has no Metal, which iOS 26 hardware always has.
    static let shared = StatusMarkRenderer()

    let device: MTLDevice
    nonisolated static let pixelFormat = MTLPixelFormat.bgra8Unorm
    /// The colours the shader writes are sRGB, as the prototype's were.
    let colorSpace = CGColorSpace(name: CGColorSpace.sRGB)!

    private let queue: MTLCommandQueue
    private let pipeline: MTLRenderPipelineState
    private let depthState: MTLDepthStencilState
    private nonisolated static let samples = 4
    /// The multisampled colour and depth targets, by pixel side. On Apple's
    /// GPUs they live only in tile memory.
    private var targets: [Int: (color: MTLTexture, depth: MTLTexture)] = [:]
    private var stills: [StillKey: CGImage] = [:]

    private init?() {
        guard let gpu = Self.gpu else { return nil }
        device = gpu.device
        queue = gpu.queue
        pipeline = gpu.pipeline
        depthState = gpu.depthState
    }

    /// What drawing needs from Metal, compiled once. The shader is compiled
    /// from source: tens of milliseconds the first time, so the app starts
    /// it off the main thread at launch (`prepare()`). A `static let` is
    /// made once, under a lock: a mark that draws before it is ready waits
    /// for that one compile, and nothing compiles twice.
    private nonisolated static let gpu: GPU? = GPU()

    /// Compiles the shader in the background, so the first mark on the
    /// screen does not.
    nonisolated static func prepare() {
        Task.detached(priority: .utility) { _ = gpu }
    }

    /// Metal's device, queue and states are safe to use from any thread.
    private struct GPU: @unchecked Sendable {
        let device: MTLDevice
        let queue: MTLCommandQueue
        let pipeline: MTLRenderPipelineState
        let depthState: MTLDepthStencilState

        nonisolated init?() {
            let began = CACurrentMediaTime()
            guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue() else { return nil }
            let library: MTLLibrary
            do {
                library = try device.makeLibrary(source: StatusMarkShader.source, options: nil)
            } catch {
                StatusMarkRenderer.log.fault("The status mark's shader did not compile: \(error.localizedDescription)")
                return nil
            }
            let p = MTLRenderPipelineDescriptor()
            p.label = "Status mark"
            p.vertexFunction = library.makeFunction(name: "markVertex")
            p.fragmentFunction = library.makeFunction(name: "markFragment")
            p.colorAttachments[0].pixelFormat = StatusMarkRenderer.pixelFormat
            p.depthAttachmentPixelFormat = .depth32Float
            p.rasterSampleCount = StatusMarkRenderer.samples
            let d = MTLDepthStencilDescriptor()
            d.depthCompareFunction = .lessEqual
            d.isDepthWriteEnabled = true
            guard let pipeline = try? device.makeRenderPipelineState(descriptor: p),
                  let depthState = device.makeDepthStencilState(descriptor: d) else { return nil }
            self.device = device
            self.queue = queue
            self.pipeline = pipeline
            self.depthState = depthState
            StatusMarkRenderer.log.debug("Status mark shader ready in \(Int((CACurrentMediaTime() - began) * 1000)) ms, \(Thread.isMainThread ? "on" : "off") the main thread")
        }
    }

    private nonisolated static let log = Logger(subsystem: "dev.nanode.app", category: "StatusMark")

    func makeCommandBuffer() -> MTLCommandBuffer? { queue.makeCommandBuffer() }

    // MARK: Drawing a pose

    /// Encodes one frame of `pose` into `texture` (square, `pixelFormat`),
    /// with the mark's slot `slot` pixels across.
    func encode(_ pose: MarkPose, slot: Double, into texture: MTLTexture, commandBuffer: MTLCommandBuffer) {
        let side = texture.width
        guard let target = target(side: side) else { return }
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = target.color
        pass.colorAttachments[0].resolveTexture = texture
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].clearColor = MTLClearColor(red: 0, green: 0, blue: 0, alpha: 0)
        pass.colorAttachments[0].storeAction = .multisampleResolve
        pass.depthAttachment.texture = target.depth
        pass.depthAttachment.loadAction = .clear
        pass.depthAttachment.clearDepth = 1
        pass.depthAttachment.storeAction = .dontCare
        guard let encoder = commandBuffer.makeRenderCommandEncoder(descriptor: pass) else { return }
        encoder.setRenderPipelineState(pipeline)
        encoder.setDepthStencilState(depthState)

        var view = Self.view(pose, scale: 2 * slot / (MarkCamera.reference.span * Double(side)))
        encoder.setVertexBytes(&view, length: MemoryLayout<ViewUniforms>.stride, index: 1)
        encoder.setFragmentBytes(&view, length: MemoryLayout<ViewUniforms>.stride, index: 1)
        withUnsafeTemporaryAllocation(of: BlockUniforms.self, capacity: 6) { blocks in
            let count = Self.blocks(pose, into: blocks)
            guard count > 0, let base = blocks.baseAddress else { return }
            let length = MemoryLayout<BlockUniforms>.stride * count
            encoder.setVertexBytes(base, length: length, index: 0)
            encoder.setFragmentBytes(base, length: length, index: 0)
            encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 36, instanceCount: count)
        }
        encoder.endEncoding()
    }

    /// The image of a pose, `pixels` on a side, with the slot `slot` pixels
    /// across. Waits for the GPU: for a frame drawn once.
    func image(of pose: MarkPose, slot: Double, pixels: Int) -> CGImage? {
        let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: Self.pixelFormat, width: pixels, height: pixels, mipmapped: false)
        d.usage = .renderTarget
        d.storageMode = .shared
        guard let texture = device.makeTexture(descriptor: d), let commands = queue.makeCommandBuffer() else { return nil }
        encode(pose, slot: slot, into: texture, commandBuffer: commands)
        commands.commit()
        commands.waitUntilCompleted()
        let row = pixels * 4
        var bytes = [UInt8](repeating: 0, count: row * pixels)
        bytes.withUnsafeMutableBytes { texture.getBytes($0.baseAddress!, bytesPerRow: row, from: MTLRegionMake2D(0, 0, pixels, pixels), mipmapLevel: 0) }
        guard let provider = CGDataProvider(data: Data(bytes) as CFData) else { return nil }
        // BGRA, premultiplied: cleared to transparent, edges resolved by coverage.
        let info = CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
        return CGImage(width: pixels, height: pixels, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: row, space: colorSpace,
                       bitmapInfo: info, provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent)
    }

    /// A state's still frame, drawn once per size and shared. Only Working
    /// has helpers and a loop; every other state is one image per size.
    func still(_ state: StatusMarkState, helpers: Int, loop: WorkLoop, slot: Double, pixels: Int) -> CGImage? {
        let working = state == .work
        let key = StillKey(state: state, helpers: working ? helpers : 0, loop: working ? loop : .round, slot: slot, pixels: pixels)
        if let image = stills[key] { return image }
        let image = image(of: state.still(helpers: key.helpers, loop: key.loop), slot: slot, pixels: pixels)
        stills[key] = image
        return image
    }

    private struct StillKey: Hashable {
        var state: StatusMarkState
        var helpers: Int
        var loop: WorkLoop
        var slot: Double
        var pixels: Int
    }

    private func target(side: Int) -> (color: MTLTexture, depth: MTLTexture)? {
        if let t = targets[side] { return t }
        func make(_ format: MTLPixelFormat) -> MTLTexture? {
            let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: format, width: side, height: side, mipmapped: false)
            d.textureType = .type2DMultisample
            d.sampleCount = Self.samples
            d.usage = .renderTarget
            d.storageMode = device.supportsFamily(.apple1) ? .memoryless : .private
            return device.makeTexture(descriptor: d)
        }
        guard let color = make(Self.pixelFormat), let depth = make(.depth32Float) else { return nil }
        targets[side] = (color, depth)
        return (color, depth)
    }

    // MARK: Uniforms

    /// `StatusMark.metal`'s `MarkBlock`.
    struct BlockUniforms {
        var rotation: simd_float3x3
        var extent: SIMD3<Float>
        var centre: SIMD3<Float>
        var light: SIMD3<Float>
        var ramp0: SIMD3<Float>, ramp1: SIMD3<Float>, ramp2: SIMD3<Float>, ramp3: SIMD3<Float>
    }

    /// `StatusMark.metal`'s `MarkView`.
    struct ViewUniforms {
        var right: SIMD3<Float>
        var up: SIMD3<Float>
        var eye: SIMD3<Float>
        var centre: SIMD2<Float>
        var scale: Float
    }

    /// Where the drawing sits: the reference bounds' middle at its middle,
    /// `scale` clip units to the world unit. (The prototype set the
    /// vertical centre with the wrong sign, which drew every mark about a
    /// twentieth of its size too high; here it is centred.)
    static func view(_ pose: MarkPose, scale: Double) -> ViewUniforms {
        let ref = MarkCamera.reference
        return ViewUniforms(
            right: SIMD3<Float>(MarkCamera.right), up: SIMD3<Float>(MarkCamera.up), eye: SIMD3<Float>(MarkCamera.eye),
            centre: SIMD2<Float>(Float(ref.cx - pose.dx), Float(ref.cy)),
            scale: Float(scale))
    }

    /// The pose's visible blocks, in order, into `out`; returns how many.
    static func blocks(_ pose: MarkPose, into out: UnsafeMutableBufferPointer<BlockUniforms>) -> Int {
        // The light is fixed to the light's frame, so a block that turns
        // within it is lit as it turns.
        let light = simd_act(pose.lq, MarkCamera.light)
        var n = 0
        for i in 0..<6 {
            let b = pose.blocks[i]
            if b.box.h.min() < 0.004 { continue }
            let qb = b.turn != 0 ? pose.q * simd_quatd(angle: b.turn, axis: [0, 0, 1]) : pose.q
            // No two blocks ever share a face exactly.
            let grow = 1 + Double(i) * 0.003
            let ramp = MarkPalette.ramp(of: b.tone)
            out[n] = BlockUniforms(
                rotation: simd_float3x3(simd_quatf(vector: SIMD4<Float>(qb.vector))),
                extent: SIMD3<Float>(b.box.h * grow),
                centre: SIMD3<Float>(simd_act(pose.q, b.box.c)),
                light: SIMD3<Float>(simd_act(qb.inverse, light)),
                ramp0: SIMD3<Float>(ramp[0]), ramp1: SIMD3<Float>(ramp[1]), ramp2: SIMD3<Float>(ramp[2]), ramp3: SIMD3<Float>(ramp[3]))
            n += 1
        }
        return n
    }
}
