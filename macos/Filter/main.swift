// The faiawooru content filter, a Network Extension system extension. It decides nothing itself: each new
// outgoing flow is held while faiawooru-daemon is asked about it (see Bridge.swift).
import Foundation
import NetworkExtension

autoreleasepool {
    NEProvider.startSystemExtensionMode()
}
dispatchMain()
