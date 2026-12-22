import AppKit
import Vision

let root = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
func recognize(_ url: URL) throws {
    let path = url.path
    guard (try? url.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true else { exit(1) }
    guard let image = NSImage(contentsOfFile: path),
          let cg = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else { exit(1) }
    let request = VNRecognizeTextRequest()
    request.recognitionLevel = .accurate
    try VNImageRequestHandler(cgImage: cg).perform([request])
    guard request.results?.isEmpty == false else { exit(1) }
    for o in request.results ?? [] {
        if let t = o.topCandidates(1).first { print(t.string) }
    }
}

let captures = CommandLine.arguments.dropFirst(2)
if captures.isEmpty {
    guard let files = FileManager.default.enumerator(at: root, includingPropertiesForKeys: nil,
                                                     errorHandler: { _, _ in exit(1) }) else { exit(1) }
    for case let url as URL in files where url.pathExtension.lowercased() == "png" {
        try recognize(url)
    }
} else {
    for name in captures {
        try recognize(root.appendingPathComponent(name))
    }
}
