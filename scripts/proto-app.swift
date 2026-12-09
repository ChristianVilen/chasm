// A window around the HTML prototype whose menu claims only ⌘Q, ⌘R and the
// clipboard keys, so ⌘W, ⌘T, ⌘N and the rest reach the page as they reach
// the real app. Run through scripts/proto-app.
import AppKit
import WebKit

final class App: NSObject, NSApplicationDelegate, WKUIDelegate {
    let url: URL
    var window: NSWindow!
    var web: WKWebView!

    init(url: URL) { self.url = url }

    func applicationDidFinishLaunching(_: Notification) {
        let config = WKWebViewConfiguration()
        config.preferences.setValue(true, forKey: "developerExtrasEnabled")
        web = WKWebView(frame: .zero, configuration: config)
        web.uiDelegate = self
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1440, height: 900),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false
        )
        window.title = "chasm prototype"
        window.contentView = web
        window.setFrameAutosaveName("chasm-proto-app")
        window.center()
        window.makeKeyAndOrderFront(nil)
        if url.isFileURL {
            web.loadFileURL(url, allowingReadAccessTo: url.deletingLastPathComponent())
        } else {
            web.load(URLRequest(url: url))
        }
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_: NSApplication) -> Bool { true }

    @objc func reload(_: Any?) { web.reload() }

    // window.confirm / alert from the prototype
    func webView(_: WKWebView, runJavaScriptAlertPanelWithMessage message: String,
                 initiatedByFrame _: WKFrameInfo, completionHandler: @escaping () -> Void)
    {
        let a = NSAlert(); a.messageText = message; a.runModal(); completionHandler()
    }

    func webView(_: WKWebView, runJavaScriptConfirmPanelWithMessage message: String,
                 initiatedByFrame _: WKFrameInfo, completionHandler: @escaping (Bool) -> Void)
    {
        let a = NSAlert(); a.messageText = message
        a.addButton(withTitle: "OK"); a.addButton(withTitle: "Cancel")
        completionHandler(a.runModal() == .alertFirstButtonReturn)
    }
}

func item(_ title: String, _ action: Selector, _ key: String, target: AnyObject? = nil) -> NSMenuItem {
    let i = NSMenuItem(title: title, action: action, keyEquivalent: key)
    i.target = target
    return i
}

let target = CommandLine.arguments.dropFirst().first ?? ""
guard let url = target.contains("://") ? URL(string: target) : URL(fileURLWithPath: target) else {
    FileHandle.standardError.write("proto-app: not a URL or path: \(target)\n".data(using: .utf8)!)
    exit(2)
}

let app = NSApplication.shared
let delegate = App(url: url)
app.delegate = delegate
app.setActivationPolicy(.regular)

// Only these keys are the window's; ⌘Z is left to the page, which has its own undo.
let menu = NSMenu()
let appItem = NSMenuItem(); let appMenu = NSMenu()
appMenu.addItem(item("Reload", #selector(App.reload(_:)), "r", target: delegate))
appMenu.addItem(.separator())
appMenu.addItem(item("Quit", #selector(NSApplication.terminate(_:)), "q"))
appItem.submenu = appMenu; menu.addItem(appItem)
let editItem = NSMenuItem(); let editMenu = NSMenu(title: "Edit")
editMenu.addItem(item("Cut", #selector(NSText.cut(_:)), "x"))
editMenu.addItem(item("Copy", #selector(NSText.copy(_:)), "c"))
editMenu.addItem(item("Paste", #selector(NSText.paste(_:)), "v"))
editMenu.addItem(item("Select All", #selector(NSText.selectAll(_:)), "a"))
editItem.submenu = editMenu; menu.addItem(editItem)
app.mainMenu = menu
app.run()
