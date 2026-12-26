import SwiftUI
import UIKit

@_silgen_name("FixtureLog") func fixtureLog(_ event: NSDictionary)

struct Screen: View {
    @State private var name = ""
    @State private var secret = ""
    @State private var count = 0
    @State private var busy = false

    var body: some View {
        VStack(spacing: 16) {
            Text("Count \(count)").accessibilityIdentifier("s-count")
            Button("Add") { count += 1; fixtureLog(["e": "s-tap", "n": count]) }.accessibilityIdentifier("s-add")
            Button("Busy") { busy.toggle() }.accessibilityIdentifier("s-busy")
            TextField("Name", text: $name)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
                .accessibilityIdentifier("s-field")
                .onChange(of: name) { _, v in fixtureLog(["e": "s-text", "v": v]) }
            SecureField("Secret", text: $secret)
                .accessibilityIdentifier("s-secret")
                .onChange(of: secret) { _, v in fixtureLog(["e": "s-secret", "v": v]) }
            if busy { ProgressView().accessibilityIdentifier("s-spinner") }
            Spacer()
        }
        .textFieldStyle(.roundedBorder)
        .padding()
        .navigationTitle("SwiftUI")
    }
}

/// A list under a tab bar, and over it what the launch argument `-over` names.
/// What `-later` names opens by itself after a while, and what `-opens` names
/// by the button "Open". With `-moving YES` something in the title bar never
/// rests.
struct Shop: View {
    private let later = UserDefaults.standard.string(forKey: "later") ?? ""
    private let opens = UserDefaults.standard.string(forKey: "opens") ?? ""
    private let moving = UserDefaults.standard.bool(forKey: "moving")
    @State private var over = UserDefaults.standard.string(forKey: "over") ?? ""
    @State private var sort = "name"

    private func shows(_ name: String) -> Binding<Bool> {
        Binding(get: { over == name }, set: { if !$0 { over = ""; fixtureLog(["e": "closed", "v": name]) } })
    }

    private func open(_ name: String) {
        over = name
        fixtureLog(["e": "opened", "v": name])
    }

    private func form(_ name: String) -> some View {
        VStack(spacing: 16) {
            Text("In the \(name)")
            Button("Save") { fixtureLog(["e": "save", "v": name]) }
            Button("Wait") {}.disabled(true)
        }
    }

    private var list: some View {
        List(sort == "name" ? Array(1 ..< 41) : (1 ..< 41).reversed(), id: \.self) { n in
            HStack {
                Text("Item \(n)")
                Spacer()
                Button("Add") { fixtureLog(["e": "add", "n": n]) }.buttonStyle(.borderless)
            }
        }
        .navigationTitle("Shop")
        .toolbar {
            Menu("Sort", systemImage: "arrow.up.arrow.down") {
                Picker("Sort By", selection: $sort.animation()) {
                    Text("By name").tag("name")
                    Text("By price").tag("price")
                }
            }
            Button("Pay") {}.disabled(true)
            if !opens.isEmpty { Button("Open") { open(opens) } }
            if moving { Moving() }
        }
    }

    var body: some View {
        TabView {
            NavigationStack { list }.tabItem { Label("Goods", systemImage: "bag") }
            Text("Nothing").tabItem { Label("Orders", systemImage: "tray") }
        }
        .task {
            guard !later.isEmpty else { return }
            try? await Task.sleep(for: .seconds(2))
            open(later)
        }
        .sheet(isPresented: shows("sheet")) { form("sheet") }
        .sheet(isPresented: shows("details")) { Details() }
        .sheet(isPresented: shows("half")) { form("half").presentationDetents([.medium]) }
        .sheet(isPresented: shows("beside")) {
            form("beside").presentationDetents([.medium]).presentationBackgroundInteraction(.enabled)
        }
        .sheet(isPresented: shows("held")) {
            form("held").presentationDetents([.medium]).interactiveDismissDisabled()
        }
        .sheet(isPresented: shows("two")) {
            form("lower").sheet(isPresented: .constant(true)) { form("two").presentationDetents([.medium]) }
        }
        .fullScreenCover(isPresented: shows("cover")) { form("cover") }
        .popover(isPresented: shows("popover")) { form("popover").padding().presentationCompactAdaptation(.popover) }
        .confirmationDialog("Sure?", isPresented: shows("dialog"), titleVisibility: .visible) { Button("Empty it") {} }
        .alert("Oh no", isPresented: shows("alert")) { Button("Fine") {} }
    }
}

/// A form with titles over its fields, and a date that a calendar in a popover
/// changes.
struct Details: View {
    @State private var title = "Email landlord"
    @State private var notes = "Radiator in the bedroom stays cold"
    @State private var priority = "None"
    @State private var isDue = true
    @State private var date = Date(timeIntervalSince1970: 1_797_940_800)

    var body: some View {
        Form {
            Section("Title") { TextField("Title", text: $title) }
            Section("Notes") { TextField("Notes", text: $notes, axis: .vertical).lineLimit(3...) }
            Section {
                Picker("Priority", selection: $priority) {
                    ForEach(["None", "Low", "High"], id: \.self) { Text($0) }
                }
                .onChange(of: priority) { _, to in fixtureLog(["e": "priority", "v": to]) }
                Toggle("Due Date", isOn: $isDue)
                    .onChange(of: isDue) { _, on in fixtureLog(["e": "due", "v": on]) }
                if isDue {
                    DatePicker("Due", selection: $date, displayedComponents: .date)
                        .onChange(of: date) { fixtureLog(["e": "date"]) }
                }
            }
        }
    }
}

/// Turns for ever.
struct Moving: View {
    var body: some View {
        TimelineView(.animation) { now in
            let turn = now.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 1)
            Rectangle().fill(.pink).frame(width: 16, height: 16).rotationEffect(.degrees(turn * 360))
        }
        .accessibilityHidden(true)
    }
}

@objc(SwiftShop) final class SwiftShop: NSObject {
    @MainActor @objc static func make() -> UIViewController { UIHostingController(rootView: Shop()) }
}

@objc(SwiftScreen) final class SwiftScreen: NSObject {
    @MainActor @objc static func make() -> UIViewController { UIHostingController(rootView: Screen()) }
}
