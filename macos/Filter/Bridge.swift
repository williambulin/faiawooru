import Foundation
import os.log

/// The link to faiawooru-daemon. The extension listens on its Mach service (NEMachServiceName in Info.plist);
/// the daemon connects, says hello, and from then on gets a message per new flow and answers allow / drop.
///
/// Only a root process signed by our team as com.williambulin.faiawooru-daemon may connect.
final class Bridge {
    static let shared = Bridge()

    private let queue = DispatchQueue(label: "com.williambulin.faiawooru.filter.bridge")
    private var listener: xpc_connection_t?
    private var daemon: xpc_connection_t?
    private let log = OSLog(subsystem: "com.williambulin.faiawooru.filter", category: "bridge")

    private static let requirement =
        "anchor apple generic and certificate leaf[subject.OU] = \"6GNA923MZR\" and identifier \"com.williambulin.faiawooru-daemon\""
    /// How long a flow waits for the daemon before it is let through.
    private static let timeout: DispatchTimeInterval = .seconds(3)

    func start() {
        queue.sync {
            guard listener == nil else { return }
            guard let extensionInfo = Bundle.main.object(forInfoDictionaryKey: "NetworkExtension") as? [String: Any],
                  let name = extensionInfo["NEMachServiceName"] as? String
            else {
                os_log("no NEMachServiceName in Info.plist", log: log, type: .error)
                return
            }
            let listener = xpc_connection_create_mach_service(name, queue, UInt64(XPC_CONNECTION_MACH_SERVICE_LISTENER))
            xpc_connection_set_event_handler(listener) { [weak self] peer in
                guard xpc_get_type(peer) == XPC_TYPE_CONNECTION else { return }
                self?.accept(peer)
            }
            xpc_connection_resume(listener)
            self.listener = listener
            os_log("listening on %{public}@", log: log, type: .info, name)
        }
    }

    /// On `queue`.
    private func accept(_ peer: xpc_connection_t) {
        guard xpc_connection_get_euid(peer) == 0,
              xpc_connection_set_peer_code_signing_requirement(peer, Self.requirement) == 0
        else {
            os_log("refused a connection (not root, or not a faiawooru-daemon)", log: log, type: .error)
            xpc_connection_cancel(peer)
            return
        }
        xpc_connection_set_event_handler(peer) { [weak self] event in
            guard let self else { return }
            let type = xpc_get_type(event)
            if type == XPC_TYPE_DICTIONARY {
                guard let kind = xpc_dictionary_get_string(event, "type"), String(cString: kind) == "hello" else { return }
                if let old = self.daemon, (old as AnyObject) !== (peer as AnyObject) {
                    xpc_connection_cancel(old)
                }
                self.daemon = peer
                os_log("daemon connected", log: self.log, type: .info)
                if let reply = xpc_dictionary_create_reply(event) {
                    xpc_dictionary_set_bool(reply, "ok", true)
                    xpc_connection_send_message(peer, reply)
                }
            } else if type == XPC_TYPE_ERROR {
                if let daemon = self.daemon, (daemon as AnyObject) === (peer as AnyObject) {
                    self.daemon = nil
                    os_log("daemon gone: letting everything through", log: self.log, type: .info)
                }
            }
        }
        xpc_connection_resume(peer)
    }

    /// Asks the daemon about a flow. Returns false when no daemon is connected (let the flow through now);
    /// otherwise `decide` is called exactly once, later, with the answer (or `true` after the timeout).
    func ask(_ message: xpc_object_t, decide: @escaping (Bool) -> Void) -> Bool {
        guard let daemon = queue.sync(execute: { self.daemon }) else { return false }
        // Sent after handleNewFlow has returned .pause(), so the answer can't come before it.
        queue.async {
            var done = false
            let finish = { (allow: Bool) in
                if !done {
                    done = true
                    decide(allow)
                }
            }
            xpc_connection_send_message_with_reply(daemon, message, self.queue) { reply in
                finish(xpc_get_type(reply) == XPC_TYPE_DICTIONARY ? xpc_dictionary_get_bool(reply, "allow") : true)
            }
            self.queue.asyncAfter(deadline: .now() + Self.timeout) { finish(true) }
        }
        return true
    }
}
