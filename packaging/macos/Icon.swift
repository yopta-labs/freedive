import CoreGraphics
import Foundation
import ImageIO

private let rgb = CGColorSpace(name: CGColorSpace.sRGB)!

private func color(_ hex: Int, _ alpha: CGFloat = 1) -> CGColor {
    func channel(_ shift: Int) -> CGFloat { CGFloat((hex >> shift) & 255) / 255 }
    return CGColor(srgbRed: channel(16), green: channel(8), blue: channel(0), alpha: alpha)
}

private func icon(_ pixels: Int) -> CGImage {
    let c = CGContext(data: nil, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: 0,
                      space: rgb, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    c.translateBy(x: 0, y: CGFloat(pixels))
    let scale = CGFloat(pixels) / 1024
    c.scaleBy(x: scale, y: -scale)

    func point(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: x, y: y) }
    func fill(_ path: CGPath, _ colors: [CGColor], _ from: CGPoint, _ to: CGPoint) {
        c.saveGState()
        c.addPath(path)
        c.clip(using: .evenOdd)
        let gradient = CGGradient(colorsSpace: rgb, colors: colors as CFArray, locations: nil)!
        let bounds: CGGradientDrawingOptions = [.drawsBeforeStartLocation, .drawsAfterEndLocation]
        c.drawLinearGradient(gradient, start: from, end: to, options: bounds)
        c.restoreGState()
    }

    let tile = CGMutablePath()
    tile.move(to: point(378, 100))
    tile.addLine(to: point(646, 100))
    tile.addCurve(to: point(924, 378), control1: point(864, 100), control2: point(924, 160))
    tile.addLine(to: point(924, 646))
    tile.addCurve(to: point(646, 924), control1: point(924, 864), control2: point(864, 924))
    tile.addLine(to: point(378, 924))
    tile.addCurve(to: point(100, 646), control1: point(160, 924), control2: point(100, 864))
    tile.addLine(to: point(100, 378))
    tile.addCurve(to: point(378, 100), control1: point(100, 160), control2: point(160, 100))
    tile.closeSubpath()
    fill(tile, [color(0x414081), color(0x19194f), color(0x070c2c)], point(300, 80), point(584, 896))
    c.addPath(tile)
    c.clip()

    let light = [color(0x00dfd9, 0.42), color(0x008acc, 0)]
    let glow = CGGradient(colorsSpace: rgb, colors: light as CFArray, locations: nil)!
    let center = point(563, 653)
    c.drawRadialGradient(glow, startCenter: center, startRadius: 0, endCenter: center, endRadius: 414, options: [])
    c.addPath(tile)
    c.setStrokeColor(color(0xcfdfff, 0.20))
    c.setLineWidth(8)
    c.strokePath()

    c.saveGState()
    c.translateBy(x: 512, y: 622)
    c.rotate(by: -.pi / 11)
    let outer = CGRect(x: -321, y: -152, width: 642, height: 304)
    let pool = CGPath(ellipseIn: outer, transform: nil)
    fill(pool, [color(0x076399), color(0x080c36)], point(0, 92), point(0, -118))

    let ring = CGMutablePath()
    ring.addEllipse(in: outer)
    ring.addEllipse(in: CGRect(x: -263, y: -128, width: 526, height: 205))
    fill(ring, [color(0x12c5ca), color(0x72ffea), color(0x00ccb9)], point(-320, -82), point(310, 118))
    c.restoreGState()

    c.translateBy(x: -16, y: -26)
    let pointer = CGMutablePath()
    pointer.move(to: point(605, 653))
    pointer.addQuadCurve(to: point(631, 639), control: point(633, 671))
    pointer.addLine(to: point(604, 289))
    pointer.addQuadCurve(to: point(580, 282), control: point(601, 261))
    pointer.addLine(to: point(511, 371))
    pointer.addLine(to: point(431, 231))
    pointer.addQuadCurve(to: point(405, 224), control: point(421, 214))
    pointer.addLine(to: point(336, 264))
    pointer.addQuadCurve(to: point(329, 290), control: point(319, 274))
    pointer.addLine(to: point(409, 430))
    pointer.addLine(to: point(298, 444))
    pointer.addQuadCurve(to: point(292, 470), control: point(268, 447))
    pointer.closeSubpath()
    c.saveGState()
    c.setShadow(offset: CGSize(width: 0, height: -14 * scale), blur: 36 * scale, color: color(0x05062e, 0.65))
    c.setFillColor(color(0x8fffea))
    c.addPath(pointer)
    c.fillPath()
    c.restoreGState()
    fill(pointer, [color(0xffffff), color(0xd4ffff), color(0x18ffda)], point(384, 279), point(623, 666))
    return c.makeImage()!
}

guard CommandLine.arguments.count == 2 else {
    fatalError("Укажите каталог для значков формата .iconset")
}
let directory = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
for size in [16, 32, 128, 256, 512] {
    for ratio in [1, 2] {
        let suffix = ratio == 2 ? "@2x" : ""
        let url = directory.appendingPathComponent("icon_\(size)x\(size)\(suffix).png")
        let destination = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil)!
        CGImageDestinationAddImage(destination, icon(size * ratio), nil)
        guard CGImageDestinationFinalize(destination) else { fatalError("Не удалось записать \(url.path)") }
    }
}
