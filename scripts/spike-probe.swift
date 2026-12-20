// SPIKE S4 (M1 T0): what does this machine offer for Conch's renderer? Throwaway, never merged.
// Run: swift scripts/spike-probe.swift
import CoreGraphics
import CoreText
import CryptoKit
import Foundation
import Metal

func out(_ s: String) { print("S4 " + s) }

func sysctlString(_ name: String) -> String {
    var size = 0
    sysctlbyname(name, nil, &size, nil, 0)
    var buf = [CChar](repeating: 0, count: max(size, 1))
    sysctlbyname(name, &buf, &size, nil, 0)
    return String(cString: buf)
}

out("macOS \(ProcessInfo.processInfo.operatingSystemVersionString), hw.model \(sysctlString("hw.model"))")

// --- Metal ---------------------------------------------------------------------------------
if let dev = MTLCreateSystemDefaultDevice() {
    out("metal device: \(dev.name); unified=\(dev.hasUnifiedMemory) apple7=\(dev.supportsFamily(.apple7)) apple9=\(dev.supportsFamily(.apple9)) mac2=\(dev.supportsFamily(.mac2))")

    let desc = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 4, height: 4, mipmapped: false)
    desc.usage = [.renderTarget]
    desc.storageMode = .shared
    if let tex = dev.makeTexture(descriptor: desc), let queue = dev.makeCommandQueue(), let cb = queue.makeCommandBuffer() {
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = tex
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].storeAction = .store
        pass.colorAttachments[0].clearColor = MTLClearColor(red: 1, green: 0, blue: 0, alpha: 1)
        cb.makeRenderCommandEncoder(descriptor: pass)?.endEncoding()
        cb.commit()
        cb.waitUntilCompleted()
        var px = [UInt8](repeating: 0, count: 64)
        tex.getBytes(&px, bytesPerRow: 16, from: MTLRegionMake2D(0, 0, 4, 4), mipmapLevel: 0)
        out("metal offscreen clear to red, pixel BGRA=\(Array(px[0..<4])) (expect [0, 0, 255, 255]); status=\(cb.status.rawValue) error=\(cb.error.map { "\($0)" } ?? "none")")
    } else {
        out("metal offscreen: could not create texture/queue/command buffer")
    }

    let src = "#include <metal_stdlib>\nusing namespace metal;\nfragment float4 f() { return float4(1); }\n"
    do {
        _ = try dev.makeLibrary(source: src, options: nil)
        out("metal runtime shader compile: ok")
    } catch {
        out("metal runtime shader compile: FAILED \(error)")
    }
} else {
    out("metal device: NONE")
}

// --- Fonts -----------------------------------------------------------------------------------
func psName(_ f: CTFont) -> String { CTFontCopyPostScriptName(f) as String }

for name in ["Menlo", "SF Mono", "Apple Color Emoji"] {
    out("font \"\(name)\" -> \(psName(CTFontCreateWithName(name as CFString, 13, nil)))")
}
if let mono = CTFontCreateUIFontForLanguage(.userFixedPitch, 13, nil) {
    out("system monospaced (userFixedPitch) -> \(psName(mono))")
}
let menlo = CTFontCreateWithName("Menlo" as CFString, 13, nil)
for s in ["世", "🙂", "é"] {
    let f = CTFontCreateForString(menlo, s as CFString, CFRange(location: 0, length: (s as NSString).length))
    out("fallback from Menlo for \(s) -> \(psName(f))")
}

// --- CoreText rasterisation fingerprint (compare between machines) -------------------------
func rasterHash(_ text: String, font fontName: String, color: Bool) -> String {
    let w = 200, h = 48
    let space = color ? CGColorSpace(name: CGColorSpace.sRGB)! : CGColorSpaceCreateDeviceGray()
    let info = color
        ? CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue
        : CGImageAlphaInfo.none.rawValue
    guard let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
                              space: space, bitmapInfo: info) else { return "no-context" }
    ctx.setFillColor(CGColor(gray: 0, alpha: 1))
    ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
    ctx.setShouldAntialias(true)
    ctx.setAllowsFontSmoothing(false)
    let font = CTFontCreateWithName(fontName as CFString, 26, nil)
    let attrs: [NSAttributedString.Key: Any] = [
        NSAttributedString.Key(kCTFontAttributeName as String): font,
        NSAttributedString.Key(kCTForegroundColorAttributeName as String): CGColor(gray: 1, alpha: 1),
    ]
    let line = CTLineCreateWithAttributedString(NSAttributedString(string: text, attributes: attrs))
    ctx.textPosition = CGPoint(x: 4, y: 12)
    CTLineDraw(line, ctx)
    guard let data = ctx.data else { return "no-data" }
    let bytes = Data(bytes: data, count: ctx.bytesPerRow * h)
    return SHA256.hash(data: bytes).prefix(8).map { String(format: "%02x", $0) }.joined()
}

out("raster hash Menlo \"Ag|_x\" gray : \(rasterHash("Ag|_x", font: "Menlo", color: false))")
out("raster hash Menlo \"世🙂\" color : \(rasterHash("世🙂", font: "Menlo", color: true))")
