import MapKit
import SwiftUI
import UIKit

/// Rows that a finger picks up once it has rested on one, as in an app's own
/// list. With `-grips YES` they have the grips of editing instead.
final class Rows: UITableViewController, UITableViewDragDelegate {
    private var rows = (1 ... 20).map { "Song \($0)" }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Songs"
        tableView.register(UITableViewCell.self, forCellReuseIdentifier: "c")
        tableView.dragInteractionEnabled = true
        tableView.dragDelegate = self
        tableView.isEditing = UserDefaults.standard.bool(forKey: "grips")
    }

    override func tableView(_: UITableView, numberOfRowsInSection _: Int) -> Int { rows.count }

    override func tableView(_ table: UITableView, cellForRowAt at: IndexPath) -> UITableViewCell {
        let cell = table.dequeueReusableCell(withIdentifier: "c", for: at)
        cell.textLabel?.text = rows[at.row]
        return cell
    }

    override func tableView(_: UITableView, moveRowAt from: IndexPath, to: IndexPath) {
        rows.insert(rows.remove(at: from.row), at: to.row)
        fixtureLog(["e": "order", "v": rows.prefix(6).joined(separator: ",")])
    }

    override func tableView(_: UITableView, editingStyleForRowAt _: IndexPath) -> UITableViewCell.EditingStyle { .none }

    func tableView(_: UITableView, itemsForBeginning _: UIDragSession, at: IndexPath) -> [UIDragItem] {
        fixtureLog(["e": "lifted", "v": rows[at.row]])
        return [UIDragItem(itemProvider: NSItemProvider(object: rows[at.row] as NSString))]
    }

    override func scrollViewDidScroll(_ view: UIScrollView) {
        fixtureLog(["e": "scroll", "y": view.contentOffset.y])
    }
}

struct SwiftRows: View {
    @State private var rows = (1 ... 20).map { "Task \($0)" }

    var body: some View {
        NavigationStack {
            List {
                ForEach(rows, id: \.self) { Text($0) }
                    .onMove { from, to in
                        rows.move(fromOffsets: from, toOffset: to)
                        fixtureLog(["e": "order", "v": rows.prefix(6).joined(separator: ",")])
                    }
            }
            .navigationTitle("Tasks")
        }
    }
}

/// A slider of UIKit.
struct OldSlider: UIViewRepresentable {
    func makeUIView(context _: Context) -> UISlider {
        let slider = UISlider()
        (slider.minimumValue, slider.maximumValue, slider.value) = (0, 100, 20)
        slider.accessibilityLabel = "Volume"
        slider.accessibilityIdentifier = "old-slider"
        let changed = UIAction { action in
            let value = (action.sender as? UISlider)?.value ?? 0
            fixtureLog(["e": "volume", "v": value])
        }
        slider.addAction(changed, for: .valueChanged)
        return slider
    }

    func updateUIView(_: UISlider, context _: Context) {}
}

struct Controls: View {
    @State private var brightness = 40.0
    @State private var songs = 10.0
    @State private var likes = 0

    var body: some View {
        VStack(spacing: 24) {
            Text("Volume")
            OldSlider().frame(height: 34)
            Text("Brightness")
            Slider(value: $brightness, in: 0 ... 100) { Text("Brightness") }
                .accessibilityIdentifier("new-slider")
                .onChange(of: brightness) { _, v in fixtureLog(["e": "brightness", "v": v]) }
            Slider(value: $songs, in: 0 ... 40, step: 10) { Text("Songs") }
                .accessibilityValue("\(Int(songs)) songs")
                .onChange(of: songs) { _, v in fixtureLog(["e": "songs", "v": v]) }
            Text("Likes \(likes)")
            Text("Card")
                .frame(width: 200, height: 100)
                .background(.teal)
                .onTapGesture(count: 2) { likes += 1; fixtureLog(["e": "liked", "n": likes]) }
                .onTapGesture { fixtureLog(["e": "opened"]) }
            Spacer()
        }
        .padding(24)
    }
}

/// Columns whose cards go from one to another by drag and drop.
struct Board: View {
    @State private var columns = ["Todo": ["Paint", "Sand"], "Done": ["Saw"]]

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            ForEach(["Todo", "Done"], id: \.self) { name in
                VStack(spacing: 12) {
                    Text(name).font(.headline)
                    ForEach(columns[name] ?? [], id: \.self) { card in
                        Text(card).frame(maxWidth: .infinity, minHeight: 60).background(.yellow).draggable(card)
                    }
                    Spacer()
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(.gray.opacity(0.2))
                .contentShape(Rectangle())
                .dropDestination(for: String.self) { cards, _ in
                    for card in cards {
                        for other in columns.keys {
                            columns[other]?.removeAll { $0 == card }
                        }
                        columns[name]?.append(card)
                        fixtureLog(["e": "dropped", "v": "\(card) in \(name)"])
                    }
                    return true
                }
            }
        }
        .padding(12)
    }
}

/// A photo that a pinch and a double tap zoom, with a small label in it.
final class Photo: UIViewController, UIScrollViewDelegate {
    private let scroll = UIScrollView()
    private let picture = UIImageView(image: UIImage(systemName: "photo.artframe"))

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        scroll.frame = view.bounds
        scroll.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        scroll.delegate = self
        (scroll.minimumZoomScale, scroll.maximumZoomScale) = (0.25, 8)
        picture.frame = view.bounds
        picture.contentMode = .scaleAspectFit
        picture.isUserInteractionEnabled = true
        picture.isAccessibilityElement = true
        picture.accessibilityLabel = "Photo"
        let sign = UILabel(frame: CGRect(x: view.bounds.midX - 20, y: 300, width: 40, height: 20))
        sign.text = "Sign"
        scroll.addSubview(picture)
        scroll.addSubview(sign)
        view.addSubview(scroll)
        let twice = UITapGestureRecognizer(target: self, action: #selector(tapped))
        twice.numberOfTapsRequired = 2
        scroll.addGestureRecognizer(twice)
    }

    @objc private func tapped() {
        fixtureLog(["e": "twice"])
        scroll.setZoomScale(3, animated: true)
    }

    func viewForZooming(in _: UIScrollView) -> UIView? { picture }

    func scrollViewDidEndZooming(_: UIScrollView, with _: UIView?, atScale scale: CGFloat) {
        fixtureLog(["e": "zoomed", "v": scale])
    }
}

final class MapScreen: UIViewController, MKMapViewDelegate {
    private let map = MKMapView()

    override func viewDidLoad() {
        super.viewDidLoad()
        map.frame = view.bounds
        map.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        map.accessibilityIdentifier = "map"
        map.delegate = self
        let center = CLLocationCoordinate2D(latitude: 60.17, longitude: 24.94)
        map.setRegion(MKCoordinateRegion(center: center, latitudinalMeters: 20000, longitudinalMeters: 20000), animated: false)
        view.addSubview(map)
    }

    func mapView(_ map: MKMapView, regionDidChangeAnimated _: Bool) {
        fixtureLog(["e": "region", "v": map.region.span.latitudeDelta, "x": map.region.center.longitude])
    }
}

@objc(SwiftGestures) final class SwiftGestures: NSObject {
    /// The screen of that name, if it is one for gestures.
    @MainActor @objc static func make(_ name: String) -> UIViewController? {
        switch name {
        case "rows": UINavigationController(rootViewController: Rows(style: .plain))
        case "swift-rows": UIHostingController(rootView: SwiftRows())
        case "controls": UIHostingController(rootView: Controls())
        case "board": UIHostingController(rootView: Board())
        case "photo": Photo()
        case "map": MapScreen()
        default: nil
        }
    }
}
