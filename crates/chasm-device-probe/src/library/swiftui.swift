// Reads SwiftUI's debug tree of one hosting view. Only the forked child calls
// it (see probe.m), since reading evaluates the view graph and can trap.
//
// Of each view its type is told, with its place where SwiftUI has one. A view
// without a place is told only if it is of one of the app's types, whose
// `body` made what is in it, if the app's types show in its type otherwise
// than in the one it is in, or if it is what a text or an image comes down to.

import SwiftUI
import UIKit

@MainActor private protocol DebugHost: UIView {
    func chasmDebugData() -> [_ViewDebug.Data]
}

extension _UIHostingView: DebugHost {
    fileprivate func chasmDebugData() -> [_ViewDebug.Data] { _viewDebugData() }
}

/// Views told of one host.
private let most = 3000
/// Characters told of a type's name. Those of a whole screen can take
/// megabytes.
private let longest = 3000

private struct Named {
    let name: String
    /// The app's types in it, each once.
    let apps: [String]
    /// It is one of the app's types itself.
    let isApps: Bool
    /// It is or has a text or an image, by the names SwiftUI has for them.
    let isLeaf: Bool
}

@MainActor private var names: [ObjectIdentifier: Named] = [:]

@MainActor private func named(_ type: Any.Type) -> Named {
    let key = ObjectIdentifier(type)
    if let known = names[key] { return known }
    let full = withoutTags(withoutContexts(_typeName(type, qualified: true)))
    let apps = apps(in: full)
    let made = Named(
        name: String(full.prefix(longest)), apps: apps,
        isApps: apps.first.map { full.hasPrefix($0) } ?? false,
        isLeaf: full.contains("StyledTextContentView") || full.contains("Image.Resolved")
    )
    names[key] = made
    return made
}

/// The name of a private type without where it is private to, which is an
/// address: `Module.(unknown context at $1234).Type`.
private func withoutContexts(_ name: String) -> String {
    var parts = name.components(separatedBy: "(unknown context at $")
    for i in parts.indices.dropFirst() {
        guard let end = parts[i].range(of: ").") else { continue }
        parts[i].removeSubrange(..<end.upperBound)
    }
    return parts.joined()
}

/// The name without what a build with exact lines adds to it:
/// `ChasmLines._ChasmTagged<SwiftUI.Text>` is a `SwiftUI.Text`.
private func withoutTags(_ name: String) -> String {
    let tag = Array("ChasmLines._ChasmTagged<".utf8)
    guard name.contains("ChasmLines.") else { return name }
    let bytes = Array(name.utf8)
    var out: [UInt8] = []
    var open: [Bool] = []
    var i = 0
    while i < bytes.count {
        if bytes[i] == tag[0], bytes[i...].starts(with: tag) {
            open.append(false)
            i += tag.count
            continue
        }
        var keeps = true
        if bytes[i] == UInt8(ascii: "<") {
            open.append(true)
        } else if bytes[i] == UInt8(ascii: ">"), bytes[i - 1] != UInt8(ascii: "-") {
            keeps = open.popLast() ?? true
        }
        if keeps { out.append(bytes[i]) }
        i += 1
    }
    return String(decoding: out, as: UTF8.self)
}

/// `Module.Type` names in a type's name, but the system's.
private func apps(in name: String) -> [String] {
    var found: [String] = []
    for part in name.utf8.split(whereSeparator: { "<>, []&{}():".utf8.contains($0) }) {
        guard let part = String(part), let dot = part.firstIndex(of: "."), dot != part.startIndex else { continue }
        if system.contains(String(part[..<dot])) { continue }
        if !found.contains(part) { found.append(part) }
        if found.count == 24 { break }
    }
    return found
}

private let system: Set<String> = [
    "Swift", "SwiftUI", "SwiftUICore", "UIKit", "UIKitCore", "__C", "Foundation", "Combine", "Observation",
]

/// Whether a node is only there for the sake of exact lines.
@MainActor private func isTags(_ type: Any.Type) -> Bool {
    let name = named(type).name
    return name.hasSuffix("ChasmLines.Teller") || name.hasSuffix("ChasmLines.Teller>")
        || name.hasSuffix("ChasmLines.Mark>")
}

@MainActor private struct Reader {
    let host: UIView
    let number: Int32
    let out: Int32
    var count = 0

    mutating func read(_ data: _ViewDebug.Data, in parent: Int?, seeing around: [String], leaf: Bool) {
        guard count < most else { return }
        var properties: [_ViewDebug.Property: Any] = [:]
        var children: [_ViewDebug.Data] = []
        for field in Mirror(reflecting: data).children {
            if let value = field.value as? [_ViewDebug.Property: Any] {
                properties = value
            } else if let value = field.value as? [_ViewDebug.Data] {
                children = value
            }
        }
        var parent = parent, around = around, leaf = leaf
        if let type = properties[.type] as? Any.Type, !isTags(type) {
            let named = named(type)
            var frame: CGRect?
            if let at = properties[.position] as? CGPoint, let size = properties[.size] as? CGSize {
                frame = CGRect(origin: at, size: size)
            }
            if frame != nil || named.isApps || named.apps != around || (named.isLeaf && !leaf) {
                var line: [String: Any] = ["host": Int(number), "node": count, "type": named.name]
                line["in"] = parent
                line["apps"] = named.apps.isEmpty ? nil : named.apps
                if let frame, let window = host.window {
                    let there = host.convert(frame, to: nil)
                    line["frame"] = rounded(window.convert(there, to: window.screen.coordinateSpace))
                }
                tell(line, to: out)
                parent = count
                count += 1
                around = named.apps
                leaf = named.isLeaf
            }
        }
        for child in children {
            read(child, in: parent, seeing: around, leaf: leaf)
        }
    }
}

private func rounded(_ rect: CGRect) -> [Double] {
    [rect.minX, rect.minY, rect.width, rect.height].map { side in
        let hundreds = (Double(side) * 100).rounded()
        return hundreds.isFinite ? hundreds / 100 : 0
    }
}

private func tell(_ line: [String: Any], to out: Int32) {
    guard var json = try? JSONSerialization.data(withJSONObject: line) else { return }
    json.append(10)
    json.withUnsafeBytes { bytes in
        var at = 0
        while at < bytes.count {
            let wrote = write(out, bytes.baseAddress! + at, bytes.count - at)
            if wrote <= 0 { _exit(3) }
            at += wrote
        }
    }
}

// MARK: - Exact lines

/// What a build with exact lines tells of one view (`lines.swift` of
/// chasm-device-build).
private struct Tag {
    let file: String
    let line: Int32
    let column: Int32
    let order: UInt32
    let type: Any.Type
    /// What names the view's place in SwiftUI's graph.
    let owner: UInt64
    let frame: CGRect
}

private typealias Each = @convention(c) (
    UnsafeMutableRawPointer?, UnsafePointer<UInt8>, Int, Int32, Int32, UInt32, UnsafeRawPointer, UInt64,
    UnsafePointer<Double>
) -> Void
private typealias ReadLines = @convention(c) (UnsafeMutableRawPointer?, Each) -> Void

/// The graph that a view is in.
private enum Graphs {
    private static func function<T>(_ name: String, _: T.Type) -> T? {
        dlsym(UnsafeMutableRawPointer(bitPattern: -2), name).map { unsafeBitCast($0, to: T.self) }
    }

    private static let attribute = function(
        "AGWeakAttributeGetAttribute", (@convention(c) (UInt64) -> UInt32).self
    )
    private static let graph = function(
        "AGGraphGetAttributeGraph", (@convention(c) (UInt32) -> UnsafeRawPointer?).self
    )
    private static let context = function(
        "AGGraphGetContext", (@convention(c) (UnsafeRawPointer) -> UnsafeRawPointer?).self
    )

    /// SwiftUI's object for it, which the hosting view has.
    static func of(_ owner: UInt64) -> UnsafeRawPointer? {
        guard let attribute = attribute?(owner), attribute != 0, let graph = graph?(attribute) else { return nil }
        return context?(graph)
    }

    /// Those of `graphs` that a view refers to, itself or by what it has.
    static func held(by view: UIView, of graphs: Set<UnsafeRawPointer>) -> Set<UnsafeRawPointer> {
        var held: Set<UnsafeRawPointer> = []
        func scan(_ object: UnsafeRawPointer, _ size: Int, _ depth: Int) {
            for at in 0 ..< size / 8 {
                let word = object.load(fromByteOffset: at * 8, as: UInt.self)
                guard word > 0x1_0000_0000, word & 7 == 0, let to = UnsafeRawPointer(bitPattern: word) else { continue }
                if graphs.contains(to) {
                    held.insert(to)
                } else if depth < 2 {
                    let size = malloc_size(to)
                    if size > 0, size <= 4096 { scan(to, size, depth + 1) }
                }
            }
        }
        let object = UnsafeRawPointer(Unmanaged.passUnretained(view).toOpaque())
        scan(object, malloc_size(object), 0)
        return held
    }
}

/// The type an expression comes down to without its modifiers.
private func plainest(_ name: String) -> String {
    var name = name[...]
    while name.hasPrefix("SwiftUI.ModifiedContent<") {
        name = name.dropFirst("SwiftUI.ModifiedContent<".count)
    }
    return String(name.prefix { !"<,>".contains($0) })
}

/// Tells of the views that a build with exact lines tagged. `hosts` are the
/// hosting views on the screen, each before those in it, and `readers` the
/// functions of the app's images that know of such views.
@_cdecl("chasm_probe_lines")
public func readLines(
    _ hosts: UnsafePointer<UnsafeRawPointer>, _ numbers: UnsafePointer<Int32>, _ count: Int32,
    _ readers: UnsafePointer<UnsafeRawPointer>, _ readerCount: Int32, _ out: Int32
) {
    MainActor.assumeIsolated {
        var tags: [Tag] = []
        withUnsafeMutablePointer(to: &tags) { tags in
            for i in 0 ..< Int(readerCount) {
                unsafeBitCast(readers[i], to: ReadLines.self)(tags) {
                    context, file, length, line, column, order, type, owner, frame in
                    let frame = CGRect(x: frame[0], y: frame[1], width: frame[2], height: frame[3])
                    guard frame.width > 0, frame.height > 0 else { return }
                    context!.assumingMemoryBound(to: [Tag].self).pointee.append(
                        Tag(
                            file: String(decoding: UnsafeBufferPointer(start: file, count: length), as: UTF8.self),
                            line: line, column: column, order: order, type: unsafeBitCast(type, to: Any.Type.self),
                            owner: owner, frame: frame
                        ))
                }
            }
        }
        var graphs: [UnsafeRawPointer?] = tags.map { Graphs.of($0.owner) }
        var left = Set(graphs.compactMap { $0 })
        var host: [UnsafeRawPointer: (UIView, Int32)] = [:]
        // A view in another has the graph of that one too, and comes later.
        for i in 0 ..< Int(count) where !left.isEmpty {
            let view = Unmanaged<UIView>.fromOpaque(hosts[i]).takeUnretainedValue()
            for graph in Graphs.held(by: view, of: left) {
                left.remove(graph)
                host[graph] = (view, numbers[i])
            }
        }
        for (tag, graph) in zip(tags, graphs).prefix(most) {
            // Of those that aren't on the screen the host isn't either.
            guard let graph, let (view, number) = host[graph], let window = view.window else { continue }
            let named = named(tag.type)
            let name = plainest(named.name)
            var line: [String: Any] = [
                "tag": Int(tag.order), "host": Int(number), "file": tag.file, "at": [Int(tag.line), Int(tag.column)],
                "type": name, "frame": rounded(window.convert(tag.frame, to: window.screen.coordinateSpace)),
            ]
            if !apps(in: name).isEmpty { line["own"] = true }
            tell(line, to: out)
        }
        graphs.removeAll()
    }
}

@_cdecl("chasm_probe_swiftui")
public func readHost(_ view: UnsafeRawPointer, _ number: Int32, _ out: Int32) {
    MainActor.assumeIsolated {
        let object = Unmanaged<UIView>.fromOpaque(view).takeUnretainedValue()
        guard let host = object as? any DebugHost else { return }
        var reader = Reader(host: host, number: number, out: out)
        for data in host.chasmDebugData() {
            reader.read(data, in: nil, seeing: [], leaf: false)
        }
    }
}
