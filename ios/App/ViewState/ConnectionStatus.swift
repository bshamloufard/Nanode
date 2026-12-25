/// The app's connection to the control plane.
nonisolated enum ConnectionStatus: Sendable, Hashable {
    case live
    case connecting
    case offline
}
