// Compiled into debug simulator builds of an app that `chasm device build`
// makes, to tell which line wrote each SwiftUI view. The compiler is told to
// import it into the project's own modules, whose source stays as it is.
//
// Each expression in a view builder becomes a `_ChasmTagged` of itself. What
// SwiftUI makes of that is, by construction, one of two things:
//
// - For a type that isn't known to be one view, exactly what it would have
//   made without the tag: the calls are handed on to the type itself. This is
//   the rule, and holds for sections, groups, loops, spacers, dividers,
//   anything conditional and whatever isn't listed.
// - For a listed type, the same with a modifier around it that places nothing
//   and draws nothing. It is of the kind of `offset`, which SwiftUI puts
//   around each view of a list of views and leaves their traits, such as
//   `tag` and `layoutPriority`, in place.
//
// Nothing of it runs as views move or change. A tag keeps the means to ask
// for a view's frame, and is only asked when Chasm reads the screen.

import SwiftUI
import UIKit

// MARK: - What the compiler inserts

// Not public: Swift shows a module's public extensions also to what imports
// it by way of another one, and so to targets that are to go without. Those
// that aren't see it by a testable import.
extension ViewBuilder {
    static func buildExpression<V: View>(
        _ view: V, file: StaticString = #filePath, line: Int = #line, column: Int = #column
    ) -> _ChasmTagged<V> {
        _ChasmTagged(content: view, site: Site(file: file, line: Int32(line), column: Int32(column)))
    }

    // Builders of view builders' kind also take what isn't a view.
    @_disfavoredOverload static func buildExpression<T>(_ other: T) -> T { other }

    static func buildFinalResult<T>(_ made: T) -> T { made }

    // For builders whose result has its type written out, as in
    // `@ViewBuilder var title: Text`.
    @_disfavoredOverload static func buildFinalResult<V: View>(_ made: _ChasmTagged<V>) -> V { made.content }

    @_disfavoredOverload static func buildFinalResult<each V: View>(
        _ made: TupleView < (repeat _ChasmTagged<each V>)>
    ) -> TupleView < (repeat each V)> {
        TupleView((repeat (each made.value).content))
    }
}

struct Site: Sendable {
    let file: StaticString
    let line: Int32
    let column: Int32
}

public nonisolated struct _ChasmTagged<V: View>: View {
    var content: V
    let site: Site

    public typealias Body = Never
    public var body: Never { fatalError() }

    @available(iOS 16.0, *)
    subscript(told order: UInt32) -> ModifiedContent<V, Teller> {
        ModifiedContent(content: content, modifier: Teller(site: site, type: V.self, order: order))
    }

    public static func _makeView(view: _GraphValue<Self>, inputs: _ViewInputs) -> _ViewOutputs {
        if #available(iOS 16.0, *), let order = Tags.order(of: V.self) {
            return ModifiedContent<V, Teller>._makeView(view: view[\.[told: order]], inputs: inputs)
        }
        return V._makeView(view: view[\.content], inputs: inputs)
    }

    public static func _makeViewList(view: _GraphValue<Self>, inputs: _ViewListInputs) -> _ViewListOutputs {
        if #available(iOS 16.0, *), let order = Tags.order(of: V.self) {
            return ModifiedContent<V, Teller>._makeViewList(view: view[\.[told: order]], inputs: inputs)
        }
        return V._makeViewList(view: view[\.content], inputs: inputs)
    }

    public static func _viewListCount(inputs: _ViewListCountInputs) -> Int? {
        V._viewListCount(inputs: inputs)
    }
}

// MARK: - The modifier around a view

/// A `GeometryEffect` for the sake of its view list alone. `onGeometryChange`,
/// whose means this uses, would make one view of the whole list and drop the
/// traits of what is in it.
@available(iOS 16.0, *)
nonisolated struct Teller: GeometryEffect {
    let site: Site
    let type: Any.Type
    let order: UInt32

    typealias Body = Never
    typealias AnimatableData = EmptyAnimatableData
    var animatableData: EmptyAnimatableData {
        get { EmptyAnimatableData() }
        set {}
    }

    func effectValue(size _: CGSize) -> ProjectionTransform { ProjectionTransform() }

    var action: _GeometryActionModifier<Mark> {
        let site = site, type = type, order = order
        // It reads nothing of the geometry, so SwiftUI runs it once.
        return _GeometryActionModifier(
            value: { Mark(site: site, type: type, order: order, geometry: $0) }, action: { _ in }
        )
    }

    static func _makeView(
        modifier: _GraphValue<Self>, inputs: _ViewInputs, body: @escaping (_Graph, _ViewInputs) -> _ViewOutputs
    ) -> _ViewOutputs {
        _GeometryActionModifier<Mark>._makeView(modifier: modifier[\.action], inputs: inputs, body: body)
    }
}

/// Is as old as the view in SwiftUI's graph, which alone holds it.
final class Mark: Equatable, @unchecked Sendable {
    let site: Site
    let type: Any.Type
    let order: UInt32
    let geometry: GeometryProxy

    init(site: Site, type: Any.Type, order: UInt32, geometry: GeometryProxy) {
        self.site = site
        self.type = type
        self.order = order
        self.geometry = geometry
        let me = Unmanaged.passUnretained(self)
        Tags.state.with { $0.marks[ObjectIdentifier(self)] = me }
    }

    deinit {
        _ = Tags.state.with { $0.marks.removeValue(forKey: ObjectIdentifier(self)) }
    }

    static func == (a: Mark, b: Mark) -> Bool { a === b }
}

// MARK: - Which types are tagged

enum Tags {
    struct State {
        var marks: [ObjectIdentifier: Unmanaged<Mark>] = [:]
        var known: [ObjectIdentifier: Bool] = [:]
        /// Counts views as they are made: one that is in another comes after
        /// it.
        var order: UInt32 = 0
    }

    static let state = Locked(State())

    /// Widgets and other extensions are drawn by means of their own.
    static let isOff = Bundle.main.object(forInfoDictionaryKey: "NSExtension") != nil

    /// The number of a new view of type `type`, if it is one to tag.
    static func order(of type: (some View).Type) -> UInt32? {
        if isOff { return nil }
        let id = ObjectIdentifier(type)
        func number(_ state: inout State) -> UInt32? {
            guard state.known[id] == true else { return nil }
            state.order &+= 1
            return state.order
        }
        let known = state.with { ($0.known[id] != nil, number(&$0)) }
        if known.0 { return known.1 }
        let one = isOne(type)
        return state.with {
            $0.known[id] = one
            return number(&$0)
        }
    }

    /// Whether a view of this type is always exactly one view: it is of a
    /// listed type, or what its `body` or a modifier is about is.
    static func isOne(_ type: any View.Type) -> Bool {
        func body<T: View>(_: T.Type) -> any View.Type { T.Body.self }
        var type = type
        // Some of SwiftUI's types are their own `body`.
        for _ in 0 ..< 64 {
            if type is any One.Type || type is any UIViewRepresentable.Type
                || type is any UIViewControllerRepresentable.Type || type is any Shape.Type
            {
                return true
            }
            let next = (type as? any Around.Type)?.inner ?? body(type)
            if next == Never.self || next == type { return false }
            type = next
        }
        return false
    }
}

/// SwiftUI makes views on more than one thread.
final class Locked<Value>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Value
    init(_ value: Value) { self.value = value }
    func with<R>(_ body: (inout Value) -> R) -> R {
        lock.lock()
        defer { lock.unlock() }
        return body(&value)
    }
}

/// A view around another, which decides what it is.
protocol Around {
    nonisolated static var inner: any View.Type { get }
}

extension _ChasmTagged: Around { nonisolated static var inner: any View.Type { V.self } }
extension ModifiedContent: Around where Content: View { nonisolated static var inner: any View.Type { Content.self } }

/// One view, whatever it holds. A type goes here only with a screen of it in
/// the check against a plain build. Not here, since what they are in looks at
/// what they are: Section, Group, ForEach, TupleView, Optional, AnyView,
/// EmptyView, Spacer, Divider, GridRow, DisclosureGroup and ControlGroup.
protocol One {}
extension Text: One {}
extension Image: One {}
extension AsyncImage: One {}
extension Label: One {}
extension Color: One {}
extension _ShapeView: One {}
extension Button: One {}
extension Link: One {}
extension Menu: One {}
extension Toggle: One {}
extension Slider: One {}
extension Stepper: One {}
extension Picker: One {}
extension DatePicker: One {}
extension ColorPicker: One {}
extension TextField: One {}
extension SecureField: One {}
extension TextEditor: One {}
extension ProgressView: One {}
extension GroupBox: One {}
extension HStack: One {}
extension VStack: One {}
extension ZStack: One {}
extension LazyHStack: One {}
extension LazyVStack: One {}
extension LazyHGrid: One {}
extension LazyVGrid: One {}
extension ScrollView: One {}
extension List: One {}
extension Form: One {}
extension TabView: One {}
extension GeometryReader: One {}
extension Canvas: One {}
extension TimelineView: One where Content: View {}
extension NavigationView: One {}
extension NavigationLink: One {}
@available(iOS 16.0, *) extension NavigationStack: One {}
@available(iOS 16.0, *) extension NavigationSplitView: One {}
@available(iOS 16.0, *) extension LabeledContent: One where Label: View, Content: View {}
@available(iOS 16.0, *) extension Gauge: One {}
@available(iOS 16.0, *) extension Grid: One {}
@available(iOS 16.0, *) extension Table: One {}

// MARK: - Telling

/// Tells `each` of every tagged view there is: the file and its length, the
/// line, the column, its number, its type, the owner that its geometry names
/// in SwiftUI's graph, and its frame in the window. To be called on the main
/// thread. The number in the name is changed with the arguments.
@_cdecl("chasm_lines_read_1")
public func _chasmLinesRead(
    _ context: UnsafeMutableRawPointer?,
    _ each: @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<UInt8>, Int, Int32, Int32, UInt32, UnsafeRawPointer, UInt64,
        UnsafePointer<Double>
    ) -> Void
) {
    for mark in all() {
        let frame = mark.geometry.frame(in: .global)
        let sides = [frame.minX, frame.minY, frame.width, frame.height].map(Double.init)
        let owner = withUnsafeBytes(of: mark.geometry) { $0.loadUnaligned(as: UInt64.self) }
        each(
            context, mark.site.file.utf8Start, mark.site.file.utf8CodeUnitCount, mark.site.line, mark.site.column,
            mark.order, unsafeBitCast(mark.type, to: UnsafeRawPointer.self), owner, sides
        )
    }
}

private func all() -> [Mark] {
    Tags.state.with { $0.marks.values.map { $0.takeUnretainedValue() } }.sorted { $0.order < $1.order }
}
