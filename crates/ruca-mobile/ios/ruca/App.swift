import UIKit
import WebKit
import Security

@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(_ application: UIApplication, configurationForConnecting session: UISceneSession,
                     options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        let config = UISceneConfiguration(name: "Default", sessionRole: session.role)
        config.delegateClass = Scene.self
        return config
    }
}

final class Scene: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private var screen: MobileScreen? { window?.rootViewController as? MobileScreen }

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let window = UIWindow(windowScene: scene)
        let screen = MobileScreen()
        window.rootViewController = screen
        self.window = window
        window.makeKeyAndVisible()
        if let url = options.urlContexts.first?.url { screen.receive(url) }
    }

    func scene(_ scene: UIScene, openURLContexts URLs: Set<UIOpenURLContext>) { if let url = URLs.first?.url { screen?.receive(url) } }
    func sceneWillResignActive(_ scene: UIScene) { screen?.suspend() }
    func sceneDidBecomeActive(_ scene: UIScene) { screen?.resume() }
    func sceneDidDisconnect(_ scene: UIScene) { screen?.detach(); window = nil }
}

private enum Vault {
    static let query: [String: Any] = [
        kSecClass as String: kSecClassGenericPassword,
        // Preserve pairing records when the signing configuration permits access.
        kSecAttrService as String: "dev.orca.rustmobile.host",
        kSecAttrAccount as String: "paired-host"
    ]

    static func requireSuccess(_ status: OSStatus) throws {
        if status != errSecSuccess { throw NSError(domain: NSOSStatusErrorDomain, code: Int(status)) }
    }

    static func read() throws -> String {
        var find = query
        find[kSecReturnData as String] = true
        var value: CFTypeRef?
        let status = SecItemCopyMatching(find as CFDictionary, &value)
        if status == errSecItemNotFound { return "" }
        try requireSuccess(status)
        guard let data = value as? Data, let text = String(data: data, encoding: .utf8) else {
            throw NSError(domain: NSOSStatusErrorDomain, code: Int(errSecDecode))
        }
        return text
    }

    static func write(_ value: String) throws {
        let data = Data(value.utf8)
        let update = [kSecValueData as String: data]
        let status = SecItemUpdate(query as CFDictionary, update as CFDictionary)
        if status != errSecItemNotFound { try requireSuccess(status); return }
        var add = query
        add[kSecValueData as String] = data
        add[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        try requireSuccess(SecItemAdd(add as CFDictionary, nil))
    }

    static func erase() throws {
        let status = SecItemDelete(query as CFDictionary)
        if status != errSecItemNotFound { try requireSuccess(status) }
    }
}

final class MobileScreen: UIViewController, WKScriptMessageHandler, WKNavigationDelegate {
    private static let worker = DispatchQueue(label: "dev.ruca.mobile.rpc")
    private var invitation: String?
    private var pageReady = false
    private var active = true
    private var generation: UInt64 = 0
    private var web: WKWebView!

    override func loadView() {
        view = UIView()
        view.backgroundColor = .systemBackground
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.userContentController.add(self, name: "ruca")
        web = WKWebView(frame: .zero, configuration: config)
        web.navigationDelegate = self
        web.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(web)
        let guide = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([web.topAnchor.constraint(equalTo: guide.topAnchor), web.bottomAnchor.constraint(equalTo: guide.bottomAnchor), web.leadingAnchor.constraint(equalTo: guide.leadingAnchor), web.trailingAnchor.constraint(equalTo: guide.trailingAnchor)])
        loadPage()
    }

    private func loadPage() {
        generation &+= 1
        pageReady = false
        web.isHidden = true
        if let html = orca_mobile_page() {
            defer { orca_mobile_release(html) }
            web.loadHTMLString(String(cString: html), baseURL: URL(string: "https://ruca.invalid/"))
        }
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) { loadPage() }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction, decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        let local = action.request.url?.absoluteString == "about:blank" || action.request.url?.absoluteString == "https://ruca.invalid/"
        decisionHandler(action.navigationType == .other && local ? .allow : .cancel)
    }

    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        guard message.frameInfo.isMainFrame, message.name == "ruca", let body = message.body as? [String: String], let action = body["action"] else { return }
        pageReady = true
        dispatch(action, value: body["value"] ?? "")
    }

    private func dispatch(_ action: String, value: String) {
        guard active else { return }
        generation &+= 1
        let requestID = generation
        Self.worker.async { [weak self] in
            do {
                var saved = (action == "reset-all" || action == "confirm-reset") ? "" : try Vault.read()
                var next = action
                var input = value
                while true {
                    guard let raw = orca_mobile_request(next, input, saved) else { throw NSError(domain:"ruca", code: 1) }
                    let data = Data(bytes: raw, count: strlen(raw))
                    orca_mobile_release(raw)
                    guard let reply = try JSONSerialization.jsonObject(with: data) as? [String: Any], let view = reply["view"] as? String else { throw NSError(domain:"ruca", code: 2) }
                    if reply["erase"] as? Bool == true { try Vault.erase() }
                    if let update = reply["save"] as? String { try Vault.write(update); saved = update }
                    guard let follow = reply["next"] as? String else { self?.display(view, requestID); break }
                    next = follow
                    input = ""
                }
            } catch {
                self?.display("<h1>Protected storage unavailable</h1><p>Unlock the phone and retry.</p><button data-action='home'>Retry</button><button data-action='confirm-reset'>Clear saved hosts…</button>", requestID)
            }
        }
    }

    private nonisolated func display(_ html: String, _ requestID: UInt64) {
        DispatchQueue.main.async { [weak self] in
            guard let self, self.active, self.generation == requestID, let web = self.web else { return }
            let offered = self.invitation
            let arguments: [String: Any] = ["html": html, "link": offered ?? ""]
            web.callAsyncJavaScript("window.rucaView(html);return link ? window.rucaOffer(link) : false", arguments: arguments, in: nil, in: .page) { result in
                guard self.active, self.generation == requestID, case .success(let filled) = result else { return }
                web.isHidden = false
                if filled as? Bool == true, self.invitation == offered { self.invitation = nil }
            }
        }
    }

    func receive(_ url: URL) {
        guard let scheme = url.scheme?.lowercased(), ["ruca", "orca"].contains(scheme), url.host?.lowercased() == "pair", url.absoluteString.utf8.count <= 132096 else { return }
        invitation = url.absoluteString
        if pageReady, active { dispatch("home", value: "") }
    }

    func suspend() { active = false; generation &+= 1; web?.isHidden = true }
    func resume() { active = true; if pageReady { dispatch("home", value: "") } }
    func detach() { active = false; generation &+= 1; web?.configuration.userContentController.removeScriptMessageHandler(forName: "ruca"); web?.stopLoading() }
}
