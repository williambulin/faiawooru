import Foundation
import Network
import NetworkExtension

/// Sees every new socket flow on the machine. Outgoing ones to anything but loopback are paused while the
/// daemon decides; with no daemon connected everything goes through, so faiawooru can't leave you offline.
final class FilterDataProvider: NEFilterDataProvider {
    override func startFilter(completionHandler: @escaping (Error?) -> Void) {
        Bridge.shared.start()
        // No rules: every flow comes to handleNewFlow.
        let settings = NEFilterSettings(rules: [], defaultAction: .filterData)
        apply(settings) { error in
            completionHandler(error)
        }
    }

    override func stopFilter(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {
        completionHandler()
    }

    override func handleNewFlow(_ flow: NEFilterFlow) -> NEFilterNewFlowVerdict {
        guard let socket = flow as? NEFilterSocketFlow,
              socket.direction == .outbound,
              case let .hostPort(host, port)? = socket.remoteFlowEndpoint
        else {
            return .allow()
        }
        let address: String
        switch host {
        case let .ipv4(ip):
            if ip.isLoopback { return .allow() }
            address = "\(ip)"
        case let .ipv6(ip):
            if ip.isLoopback { return .allow() }
            address = "\(ip)"
        default:
            // Not resolved yet (a name): only addresses are decided.
            return .allow()
        }

        let message = xpc_dictionary_create(nil, nil, 0)
        xpc_dictionary_set_string(message, "type", "flow")
        xpc_dictionary_set_string(message, "address", address)
        xpc_dictionary_set_int64(message, "port", Int64(port.rawValue))
        xpc_dictionary_set_int64(message, "protocol", Int64(socket.socketProtocol))
        if let host = socket.remoteHostname {
            xpc_dictionary_set_string(message, "host", host)
        }
        // The process that opened the socket (the daemon turns it into a pid and a path).
        if let token = flow.sourceProcessAuditToken ?? flow.sourceAppAuditToken {
            token.withUnsafeBytes { bytes in
                if let base = bytes.baseAddress {
                    xpc_dictionary_set_data(message, "token", base, bytes.count)
                }
            }
        }

        let asked = Bridge.shared.ask(message) { [weak self] allow in
            self?.resumeFlow(flow, with: allow ? NEFilterNewFlowVerdict.allow() : NEFilterNewFlowVerdict.drop())
        }
        return asked ? .pause() : .allow()
    }
}
