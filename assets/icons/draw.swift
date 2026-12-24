// Draws Byard Icons from icons.txt: every icon as one clean silhouette, and its
// drop on its own, for when it lights up. From the repository's root:
//
//   swiftc -O assets/icons/draw.swift -o /tmp/draw-icons && /tmp/draw-icons
//
// It writes assets/icons/<name>.svg and assets/icons/drops/<name>.svg, the page
// that shows them all (docs/design/reference/icons), and the icons an app of
// this repository carries a copy of: the ones already in its folder.
//
// A stroke is 1.75 wide with round ends. Where strokes meet they melt into each
// other (`melt`), and a drop keeps clear of the lines round it (`moat`).
import CoreGraphics
import Foundation

let width = 1.75, melt = 0.7, moat = 1.45

func fail(_ s: String) -> Never { FileHandle.standardError.write((s + "\n").data(using: .utf8)!); exit(1) }
func pt(_ x: Double, _ y: Double) -> CGPoint { CGPoint(x: x, y: y) }

// ---- Shapes.

/// A box with continuous corners: the curve starts before a circle's would.
func box(_ x: Double, _ y: Double, _ w: Double, _ h: Double, _ r: [Double]) -> CGPath {
    let p = CGMutablePath(), half = min(w, h) / 2
    let r = (r.count == 4 ? r : Array(repeating: r[0], count: 4)).map { min($0, half) }
    func reach(_ r: Double) -> (Double, Double) { let s = min(1.25 * r, half); return (s, (8 * 0.2929 * r - s) / 3) }
    let c = [(x, y, 0.0, 1.0, 1.0, 0.0), (x + w, y, -1, 0, 0, 1), (x + w, y + h, 0, -1, -1, 0), (x, y + h, 1, 0, 0, -1)]
    for (i, k) in c.enumerated() {
        let (s, t) = reach(r[i])
        let a = pt(k.0 + k.2 * s, k.1 + k.3 * s), b = pt(k.0 + k.4 * s, k.1 + k.5 * s)
        i == 0 ? p.move(to: a) : p.addLine(to: a)
        if s > 0 { p.addCurve(to: b, control1: pt(k.0 + k.2 * t, k.1 + k.3 * t), control2: pt(k.0 + k.4 * t, k.1 + k.5 * t)) }
    }
    p.closeSubpath()
    return p
}

/// The mark's drop: a circle with one corner left tight, pointing at `deg`.
func drop(_ x: Double, _ y: Double, _ r: Double, _ deg: Double) -> CGPath {
    var t = CGAffineTransform(translationX: x, y: y).rotated(by: (deg - 45) * .pi / 180)
    return box(-r, -r, 2 * r, 2 * r, [r, r, r * 0.12, r]).copy(using: &t)!
}

/// The mark itself: a circle with `n` soft lobes.
func lobes(_ x: Double, _ y: Double, _ r: Double, _ n: Double, _ a: Double, _ turn: Double) -> CGPath {
    let k = Int(n) * 8, p = CGMutablePath()
    func at(_ i: Int) -> CGPoint {
        let t = Double(i) / Double(k) * 2 * .pi, q = r * (1 + a * cos(n * t)), u = t + (turn - 90) * .pi / 180
        return pt(x + q * cos(u), y + q * sin(u))
    }
    p.move(to: at(0))
    for i in 0..<k {
        let a = at(i - 1), b = at(i), c = at(i + 1), d = at(i + 2)
        p.addCurve(to: c, control1: pt(b.x + (c.x - a.x) / 6, b.y + (c.y - a.y) / 6), control2: pt(c.x - (d.x - b.x) / 6, c.y - (d.y - b.y) / 6))
    }
    p.closeSubpath()
    return p
}

/// Points joined by straight lines, with the corners rounded.
func poly(_ pts: [CGPoint], _ r: [Double], closed: Bool) -> CGPath {
    let p = CGMutablePath(), n = pts.count
    func radius(_ i: Int) -> Double { r.count == n ? r[i] : r[0] }
    if closed {
        let last = pts[n - 1], first = pts[0]
        p.move(to: pt((last.x + first.x) / 2, (last.y + first.y) / 2))
        for i in 0..<n { p.addArc(tangent1End: pts[i], tangent2End: pts[(i + 1) % n], radius: radius(i)) }
        p.closeSubpath()
    } else {
        p.move(to: pts[0])
        for i in 1..<(n - 1) { p.addArc(tangent1End: pts[i], tangent2End: pts[i + 1], radius: radius(i)) }
        p.addLine(to: pts[n - 1])
    }
    return p
}

func arc(_ p: CGMutablePath, _ rx0: Double, _ ry0: Double, _ large: Bool, _ sweep: Bool, _ to: CGPoint) {
    let a = p.currentPoint, dx = (a.x - to.x) / 2, dy = (a.y - to.y) / 2
    if dx == 0 && dy == 0 { return }
    var rx = rx0, ry = ry0
    let l = dx * dx / (rx * rx) + dy * dy / (ry * ry)
    if l > 1 { rx *= sqrt(l); ry *= sqrt(l) }
    let num = max(0, rx * rx * ry * ry - rx * rx * dy * dy - ry * ry * dx * dx)
    let co = (large == sweep ? -1.0 : 1.0) * sqrt(num / (rx * rx * dy * dy + ry * ry * dx * dx))
    let cx = co * rx * dy / ry, cy = -co * ry * dx / rx, ox = cx + (a.x + to.x) / 2, oy = cy + (a.y + to.y) / 2
    let t1 = atan2((dy - cy) / ry, (dx - cx) / rx)
    var d = atan2((-dy - cy) / ry, (-dx - cx) / rx) - t1
    if sweep && d < 0 { d += 2 * .pi } else if !sweep && d > 0 { d -= 2 * .pi }
    let n = max(1, Int(ceil(abs(d) / (.pi / 2) - 1e-6))), s = d / Double(n), k = 4 / 3 * tan(s / 4)
    for i in 0..<n {
        let u = t1 + Double(i) * s, v = u + s
        func e(_ x: Double, _ y: Double) -> CGPoint { pt(ox + rx * x, oy + ry * y) }
        p.addCurve(to: e(cos(v), sin(v)), control1: e(cos(u) - k * sin(u), sin(u) + k * cos(u)), control2: e(cos(v) + k * sin(v), sin(v) - k * cos(v)))
    }
}

/// SVG path text, with the commands M L H V C Q A Z and their relative forms.
func svg(_ s: String) -> CGPath {
    var words: [String] = [], num = ""
    func flush() { if !num.isEmpty { words.append(num); num = "" } }
    for ch in s {
        if ch.isLetter { flush(); words.append(String(ch)) }
        else if ch == " " || ch == "," { flush() }
        else if ch == "-" { flush(); num = "-" }
        else if ch == "." && num.contains(".") { flush(); num = "." }
        else { num.append(ch) }
    }
    flush()
    let p = CGMutablePath()
    var i = 0, cmd = "M", start = CGPoint.zero
    func n() -> Double { guard i < words.count, let v = Double(words[i]) else { fail("bad path: \(s)") }; i += 1; return v }
    while i < words.count {
        if Double(words[i]) == nil { cmd = words[i]; i += 1 }
        let rel = cmd == cmd.lowercased(), at = p.isEmpty ? CGPoint.zero : p.currentPoint, ox = rel ? at.x : 0, oy = rel ? at.y : 0
        func xy() -> CGPoint { let x = n(), y = n(); return pt(ox + x, oy + y) }
        switch cmd.uppercased() {
        case "M": start = xy(); p.move(to: start); cmd = rel ? "l" : "L"
        case "L": p.addLine(to: xy())
        case "H": p.addLine(to: pt(ox + n(), at.y))
        case "V": p.addLine(to: pt(at.x, oy + n()))
        case "C": let a = xy(), b = xy(), c = xy(); p.addCurve(to: c, control1: a, control2: b)
        case "Q": let a = xy(), b = xy(); p.addQuadCurve(to: b, control: a)
        case "A": let rx = n(), ry = n(); _ = n(); let l = n() != 0, w = n() != 0; arc(p, rx, ry, l, w, xy())
        case "Z": p.closeSubpath(); p.move(to: start)
        default: fail("command \(cmd) in \(s)")
        }
    }
    return p
}

/// One shape of icons.txt; its first letter says which.
func shape(_ item: String) -> (path: CGPath, thick: Double?) {
    let w = item.split(separator: " ").map(String.init), v = w.dropFirst().compactMap(Double.init)
    func pts(_ from: Int) -> [CGPoint] { w[from...].map { let c = $0.split(separator: ",").compactMap { Double($0) }; return pt(c[0], c[1]) } }
    func list(_ s: String) -> [Double] { s.split(separator: ",").compactMap { Double($0) } }
    switch w[0] {
    case "o": return (CGPath(ellipseIn: CGRect(x: v[0] - v[2], y: v[1] - v[2], width: 2 * v[2], height: 2 * v[2]), transform: nil), nil)
    case "q": return (box(v[0], v[1], v[2], v[3], list(w[5])), nil)
    case "f": return (lobes(v[0], v[1], v[2], v[3], v[4], v.count > 5 ? v[5] : 0), nil)
    case "d": return (drop(v[0], v[1], v[2], v[3]), nil)
    case "P": return (poly(pts(2), list(w[1]), closed: false), nil)
    case "Z": return (poly(pts(2), list(w[1]), closed: true), nil)
    case "*":
        let n = Int(v[4]) * 2, p = (0..<n).map { i -> CGPoint in let a = Double(i) / Double(n) * 2 * .pi - .pi / 2, r = i % 2 == 0 ? v[2] : v[3]; return pt(v[0] + r * cos(a), v[1] + r * sin(a)) }
        return (poly(p, [v[5]], closed: true), nil)
    case "F": return (svg(w[1...].joined(separator: " ")), nil)
    case "t": return (svg(w[2...].joined(separator: " ")), v[0])
    default: return (svg(item), nil)
    }
}

// ---- Ink.

func grown(_ p: CGPath, _ by: Double) -> CGPath {
    p.union(p.copy(strokingWithWidth: 2 * by, lineCap: .round, lineJoin: .round, miterLimit: 4).normalized(using: .winding), using: .winding)
}
func shrunk(_ p: CGPath, _ by: Double) -> CGPath {
    p.subtracting(p.copy(strokingWithWidth: 2 * by, lineCap: .round, lineJoin: .round, miterLimit: 4).normalized(using: .winding), using: .winding)
}
/// The part of a body, with its stroke, that lies inside a shape: a drop that is an edge of the icon.
func edge(_ body: String, _ cut: String, whole: Bool) -> CGPath {
    // Joined to its line, it stops at the middle of the stroke: two edges on one
    // line would leave specks.
    (whole ? grown(shape(body).path.normalized(using: .winding), width / 2) : shape(body).path.normalized(using: .winding)).intersection(shape(cut).path, using: .winding)
}
func inked(_ item: String, line: Bool) -> CGPath {
    let s = shape(item)
    if line || s.thick != nil {
        return s.path.copy(strokingWithWidth: s.thick ?? width, lineCap: .round, lineJoin: .round, miterLimit: 4).normalized(using: .winding)
    }
    return s.path.normalized(using: .winding)
}
func all(_ items: [String], line: Bool, body: String = "", whole: Bool = true) -> CGPath? {
    items.reduce(nil as CGPath?) { sum, i in let p = i.hasPrefix("&") ? edge(body, String(i.dropFirst(2)), whole: whole) : inked(i, line: line); return sum?.union(p, using: .winding) ?? p }
}

// ---- The fewest curves that say the same (Schneider's fit): joining outlines
// leaves them in many pieces, and every piece costs the engine time.

let tolerance = 0.018, speck = 0.07 // no piece is shorter than a speck: the engine draws those as marks

func - (a: CGPoint, b: CGPoint) -> CGPoint { pt(a.x - b.x, a.y - b.y) }
func + (a: CGPoint, b: CGPoint) -> CGPoint { pt(a.x + b.x, a.y + b.y) }
func * (a: CGPoint, k: Double) -> CGPoint { pt(a.x * k, a.y * k) }
func dot(_ a: CGPoint, _ b: CGPoint) -> Double { a.x * b.x + a.y * b.y }
func size(_ a: CGPoint) -> Double { hypot(a.x, a.y) }
func unit(_ a: CGPoint) -> CGPoint { let l = size(a); return l > 0 ? a * (1 / l) : a }

struct Curve {
    var a, b, c, d: CGPoint
    var straight = false
    func at(_ t: Double) -> CGPoint { let u = 1 - t; return a * (u * u * u) + b * (3 * u * u * t) + c * (3 * u * t * t) + d * (t * t * t) }
    var out: CGPoint { size(b - a) > 1e-4 ? unit(b - a) : size(c - a) > 1e-4 ? unit(c - a) : unit(d - a) }
    var into: CGPoint { size(d - c) > 1e-4 ? unit(d - c) : size(d - b) > 1e-4 ? unit(d - b) : unit(d - a) }
    var length: Double { (0..<8).reduce(0) { $0 + size(at(Double($1 + 1) / 8) - at(Double($1) / 8)) } }
}

func fitted(_ p: [CGPoint], _ from: CGPoint, _ to: CGPoint) -> [Curve] {
    let n = p.count
    if n < 3 { let l = size(p[n - 1] - p[0]) / 3; return [Curve(a: p[0], b: p[0] + from * l, c: p[n - 1] - to * l, d: p[n - 1])] }
    var u = [0.0]
    for i in 1..<n { u.append(u[i - 1] + size(p[i] - p[i - 1])) }
    u = u.map { $0 / u[n - 1] }
    var split = n / 2
    for _ in 0..<6 {
        var c00 = 0.0, c01 = 0.0, c11 = 0.0, x0 = 0.0, x1 = 0.0
        for i in 0..<n {
            let t = u[i], v = 1 - t, b0 = v * v * v, b1 = 3 * t * v * v, b2 = 3 * t * t * v, b3 = t * t * t
            let a1 = from * b1, a2 = to * -b2, r = p[i] - (p[0] * (b0 + b1) + p[n - 1] * (b2 + b3))
            c00 += dot(a1, a1); c01 += dot(a1, a2); c11 += dot(a2, a2); x0 += dot(a1, r); x1 += dot(a2, r)
        }
        let det = c00 * c11 - c01 * c01, far = size(p[n - 1] - p[0])
        var l = det == 0 ? 0 : (x0 * c11 - x1 * c01) / det, r = det == 0 ? 0 : (c00 * x1 - c01 * x0) / det
        if l < 1e-3 * far || r < 1e-3 * far { l = far / 3; r = far / 3 }
        let c = Curve(a: p[0], b: p[0] + from * l, c: p[n - 1] - to * r, d: p[n - 1])
        var worst = 0.0
        for i in 0..<n { let e = size(c.at(u[i]) - p[i]); if e > worst { worst = e; split = i } }
        if worst < tolerance { return [c] }
        if worst > tolerance * 20 { break }
        for i in 0..<n {
            let t = u[i], v = 1 - t, q = c.at(t) - p[i]
            let d1 = (c.b - c.a) * (3 * v * v) + (c.c - c.b) * (6 * v * t) + (c.d - c.c) * (3 * t * t)
            let d2 = (c.c - c.b * 2 + c.a) * (6 * v) + (c.d - c.c * 2 + c.b) * (6 * t), k = dot(d1, d1) + dot(q, d2)
            if k != 0 { u[i] = min(1, max(0, t - dot(q, d1) / k)) }
        }
    }
    split = min(max(split, 1), n - 2)
    let way = unit(p[min(split + 1, n - 1)] - p[split - 1])
    return fitted(Array(p[0...split]), from, way) + fitted(Array(p[split...]), way, to)
}

func simple(_ path: CGPath) -> CGPath {
    var rings: [[Curve]] = [], now: [Curve] = [], at = CGPoint.zero, start = CGPoint.zero
    func line(_ to: CGPoint) { if size(to - at) > speck { now.append(Curve(a: at, b: at + (to - at) * (1 / 3), c: at + (to - at) * (2 / 3), d: to, straight: true)); at = to } }
    path.applyWithBlock { e in
        let q = e.pointee.points
        switch e.pointee.type {
        case .moveToPoint: if now.count > 1 { rings.append(now) }; now = []; at = q[0]; start = q[0]
        case .addLineToPoint: line(q[0])
        case .addQuadCurveToPoint: now.append(Curve(a: at, b: at + (q[0] - at) * (2 / 3), c: q[1] + (q[0] - q[1]) * (2 / 3), d: q[1])); at = q[1]
        case .addCurveToPoint: let c = Curve(a: at, b: q[0], c: q[1], d: q[2]); if c.length > speck { now.append(c); at = q[2] }
        case .closeSubpath: line(start); if !now.isEmpty { now[now.count - 1].d = start }; if now.count > 1 { rings.append(now) }; now = []; at = start
        @unknown default: break
        }
    }
    if now.count > 1 { rings.append(now) }
    let made = CGMutablePath()
    for ring in rings {
        let n = ring.count, long = { (c: Curve) in c.straight && size(c.d - c.a) > 0.6 }
        // A corner, or the end of a straight side, ends a run of curves.
        func ends(_ i: Int) -> Bool { let a = ring[(i + n - 1) % n], b = ring[i % n]; return long(a) || long(b) || dot(a.into, b.out) < 0.94 }
        let first = (0..<n).first(where: ends) ?? 0
        var pieces: [Curve] = [], i = 0
        while i < n {
            let c = ring[(first + i) % n]
            if long(c) { pieces.append(c); i += 1; continue }
            var run = [c]
            while i + run.count < n && !ends(first + i + run.count) { run.append(ring[(first + i + run.count) % n]) }
            i += run.count
            var points = [c.a]
            for r in run { let k = max(2, Int(r.length / 0.09)); for j in 1...k { points.append(r.at(Double(j) / Double(k))) } }
            pieces += fitted(points, c.out, run[run.count - 1].into)
        }
        // Weld what is still shorter than a speck to its neighbour.
        while pieces.count > 2, let k = pieces.firstIndex(where: { size($0.d - $0.a) < speck }) {
            let from = pieces[k].a
            pieces[(k + 1) % pieces.count].a = from
            pieces.remove(at: k)
        }
        made.move(to: pieces[0].a)
        for p in pieces { p.straight ? made.addLine(to: p.d) : made.addCurve(to: p.d, control1: p.b, control2: p.c) }
        made.closeSubpath()
    }
    return made
}

func text(_ p: CGPath) -> String {
    var out = ""
    func f(_ v: CGFloat) -> String {
        let r = (Double(v) * 100).rounded() / 100
        return r == r.rounded() ? String(Int(r)) : String(r)
    }
    func c(_ q: CGPoint) -> String { "\(f(q.x)) \(f(q.y))" }
    p.applyWithBlock { e in
        let q = e.pointee.points
        switch e.pointee.type {
        case .moveToPoint: out += "M" + c(q[0])
        case .addLineToPoint: out += "L" + c(q[0])
        case .addQuadCurveToPoint: out += "Q" + c(q[0]) + " " + c(q[1])
        case .addCurveToPoint: out += "C" + c(q[0]) + " " + c(q[1]) + " " + c(q[2])
        case .closeSubpath: out += "Z"
        @unknown default: break
        }
    }
    return out
}

// ---- icons.txt: `name: lines | drops that keep clear | drops that touch`, `new = old`, `# Group`.

let home = "assets/icons", page = "docs/design/reference/icons/icons.js", copies = ["crates/iris/assets/icons"]
guard let source = try? String(contentsOfFile: home + "/icons.txt", encoding: .utf8) else { fail("run it from the repository's root") }
struct Icon { let name: String, group: String; let full: String, lit: String }
var group = "", lines: [(String, String, String)] = [], same: [(String, String)] = []
for raw in source.split(separator: "\n") {
    let l = raw.trimmingCharacters(in: .whitespaces)
    if l.hasPrefix("#") { group = l.dropFirst().trimmingCharacters(in: .whitespaces) }
    else if let c = l.firstIndex(of: ":") { lines.append((String(l[..<c]), String(l[l.index(after: c)...]), group)) }
    else if let e = l.firstIndex(of: "=") { same.append((l[..<e].trimmingCharacters(in: .whitespaces), l[l.index(after: e)...].trimmingCharacters(in: .whitespaces))) }
}
var icons = [Icon?](repeating: nil, count: lines.count)
let lock = NSLock()
DispatchQueue.concurrentPerform(iterations: lines.count) { i in
    let (name, body, group) = lines[i]
    let part = body.split(separator: "|", omittingEmptySubsequences: false).map { $0.split(separator: ";").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty } }
    var ink = all(part[0], line: true)
    let clear = part.count > 1 ? all(part[1], line: false) : nil, touch = part.count > 2 ? all(part[2], line: false, body: part[0].first ?? "") : nil
    if part.count > 2, let t = all(part[2], line: false, body: part[0].first ?? "", whole: false) { ink = ink?.union(t, using: .winding) ?? t }
    if let k = ink { ink = shrunk(grown(k, melt), melt) }
    if let c = clear { ink = ink.map { $0.subtracting(grown(c, moat), using: .winding).union(c, using: .winding) } ?? c }
    let lit = [clear, touch].compactMap { $0 }.reduce(nil as CGPath?) { $0?.union($1, using: .winding) ?? $1 }
    guard let ink else { fail("\(name) is empty") }
    let made = Icon(name: name, group: group, full: text(simple(ink)), lit: lit.map { text(simple($0)) } ?? "")
    lock.lock(); icons[i] = made; lock.unlock()
}
var out = "// Byard Icons, drawn by assets/icons/draw.swift: 24 units, [silhouette, drop].\nwindow.BYARD_ICONS = {\n"
var groups: [(String, [String])] = []
for i in icons.compactMap({ $0 }) {
    out += "  \"\(i.name)\": [\"\(i.full)\", \"\(i.lit)\"],\n"
    if groups.last?.0 == i.group { groups[groups.count - 1].1.append(i.name) } else { groups.append((i.group, [i.name])) }
}
out += "};\nwindow.BYARD_ICON_GROUPS = {\n" + groups.map { "  \"\($0.0)\": \"\($0.1.joined(separator: " "))\",\n" }.joined() + "};\n"
out += "// Second names.\nfor (const [a, b] of [" + same.map { "[\"\($0.0)\", \"\($0.1)\"]" }.joined(separator: ", ") + "]) window.BYARD_ICONS[a] = window.BYARD_ICONS[b];\n"
for (a, b) in same where !icons.contains(where: { $0?.name == b }) { fail("\(a) = \(b): there is no \(b)") }
let every = icons.compactMap { $0 } + same.map { s in let o = icons.first { $0?.name == s.1 }!!; return Icon(name: s.0, group: "", full: o.full, lit: o.lit) }
let files = FileManager.default

/// Writes one file for each icon `ink` draws, and takes away the ones it no longer does.
func write(_ folder: String, only: Set<String>? = nil, _ ink: (Icon) -> String) throws {
    try files.createDirectory(atPath: folder, withIntermediateDirectories: true)
    var stale = Set(try files.contentsOfDirectory(atPath: folder).filter { $0.hasSuffix(".svg") })
    for i in every where !ink(i).isEmpty && only?.contains(i.name) ?? true {
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" width=\"24\" height=\"24\"><path fill=\"currentColor\" d=\"\(ink(i))\"/></svg>\n"
        try svg.write(toFile: "\(folder)/\(i.name).svg", atomically: true, encoding: .utf8)
        stale.remove(i.name + ".svg")
    }
    for old in stale { try files.removeItem(atPath: "\(folder)/\(old)") }
}

do {
    try out.write(toFile: page, atomically: true, encoding: .utf8)
    try write(home) { $0.full }
    try write(home + "/drops") { $0.lit }
    for app in copies {
        let used = Set(try files.contentsOfDirectory(atPath: app).filter { $0.hasSuffix(".svg") }.map { String($0.dropLast(4)) })
        for name in used where !every.contains(where: { $0.name == name }) { fail("\(app) uses \(name), and there is no \(name)") }
        try write(app, only: used) { $0.full }
        try write(app + "/drops", only: used) { $0.lit }
    }
} catch { fail("\(error)") }
print("\(icons.count) icons, \(same.count) second names")
