// Faiawooru.app's own executable (faiawooru-app). It starts the real frontend (faiawooru, next to it) and makes sure the
// content filter is installed and turned on: activating a system extension and saving the filter configuration
// have to come from the app that contains the extension, with its entitlements.
//
//     faiawooru-app [frontend arguments…]   runs the frontend, activates the filter on the way
//     faiawooru-app --uninstall           turns the filter off and removes the extension
import Foundation
import NetworkExtension
import SystemExtensions

let filterIdentifier = "com.williambulin.faiawooru.filter"

func say(_ text: String) {
    FileHandle.standardError.write(("faiawooru: " + text + "\n").data(using: .utf8)!)
    NSLog("%@", text)
}

final class ExtensionRequest: NSObject, OSSystemExtensionRequestDelegate {
    private let done: (Bool) -> Void

    init(done: @escaping (Bool) -> Void) {
        self.done = done
    }

    func request(
        _ request: OSSystemExtensionRequest,
        actionForReplacingExtension existing: OSSystemExtensionProperties,
        withExtension ext: OSSystemExtensionProperties
    ) -> OSSystemExtensionRequest.ReplacementAction {
        .replace
    }

    func requestNeedsUserApproval(_ request: OSSystemExtensionRequest) {
        say("allow the faiawooru filter in System Settings → General → Login Items & Extensions → Network Extensions")
    }

    func request(_ request: OSSystemExtensionRequest, didFinishWithResult result: OSSystemExtensionRequest.Result) {
        done(true)
    }

    func request(_ request: OSSystemExtensionRequest, didFailWithError error: Error) {
        say("system extension request failed: \(error.localizedDescription)")
        done(false)
    }
}

var pending: ExtensionRequest?

func submit(_ request: OSSystemExtensionRequest, done: @escaping (Bool) -> Void) {
    let delegate = ExtensionRequest(done: done)
    pending = delegate
    request.delegate = delegate
    OSSystemExtensionManager.shared.submitRequest(request)
}

func enableFilter() {
    let manager = NEFilterManager.shared()
    manager.loadFromPreferences { error in
        if let error {
            say("could not load the filter configuration: \(error.localizedDescription)")
            return
        }
        if manager.providerConfiguration == nil {
            let configuration = NEFilterProviderConfiguration()
            configuration.filterSockets = true
            configuration.filterPackets = false
            manager.providerConfiguration = configuration
        }
        if manager.isEnabled { return }
        manager.localizedDescription = "faiawooru"
        manager.isEnabled = true
        manager.saveToPreferences { error in
            if let error {
                say("could not turn the filter on: \(error.localizedDescription)")
            } else {
                say("filter on")
            }
        }
    }
}

func uninstall() -> Never {
    let manager = NEFilterManager.shared()
    manager.loadFromPreferences { _ in
        manager.removeFromPreferences { _ in
            let request = OSSystemExtensionRequest.deactivationRequest(forExtensionWithIdentifier: filterIdentifier, queue: .main)
            submit(request) { ok in
                say(ok ? "filter removed" : "could not remove the filter")
                exit(ok ? 0 : 1)
            }
        }
    }
    RunLoop.main.run()
    exit(0)
}

let arguments = Array(CommandLine.arguments.dropFirst())
if arguments.contains("--uninstall") {
    uninstall()
}

let frontend = Process()
frontend.executableURL = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/faiawooru")
frontend.arguments = arguments
frontend.terminationHandler = { process in
    exit(process.terminationStatus)
}
do {
    try frontend.run()
} catch {
    say("could not start the frontend: \(error.localizedDescription)")
    exit(1)
}

// Activating an extension that is already there finishes at once; a new build replaces the old one.
submit(OSSystemExtensionRequest.activationRequest(forExtensionWithIdentifier: filterIdentifier, queue: .main)) { ok in
    if ok {
        enableFilter()
    }
}
RunLoop.main.run()
