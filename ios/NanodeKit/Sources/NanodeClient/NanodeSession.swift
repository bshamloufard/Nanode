import Foundation
import NanodeProto

/// The composition root: everything the app needs, built in one call.
///
/// ```swift
/// let session = try NanodeSession.make(config: config)
/// let signedIn = try await session.restore() ?? session.signIn(email: email, password: password)
/// await signedIn.engine.start()
/// ```
///
/// The store's file depends on the signed-in user, so it (and the engine)
/// exist only once signed in: ``SignedIn``.
public struct NanodeSession: Sendable {
    public let config: ServerConfig
    public let keychain: any KeychainStore
    public let auth: AuthSession
    public let api: APIClient
    /// This install's `device_id`.
    public let deviceID: String
    let socket: any SocketTransport
    let clock: any EngineClock
    let storeRoot: URL?
    let options: EngineOptions

    /// What exists once signed in.
    public struct SignedIn: Sendable {
        public let user: SessionUser
        public let store: Store
        public let engine: SyncEngine
    }

    /// Build the parts that need no user. `storeRoot` defaults to
    /// `Application Support/Nanode/stores`.
    public static func make(
        config: ServerConfig, keychain: any KeychainStore = SystemKeychain(),
        http: any HTTPTransport = URLSessionHTTPTransport(), socket: any SocketTransport = URLSessionSocketTransport(),
        clock: any EngineClock = SystemClock(), storeRoot: URL? = nil, options: EngineOptions = EngineOptions()
    ) throws -> NanodeSession {
        let auth = AuthSession(config: config, keychain: keychain, http: http, clock: clock)
        let api = APIClient(config: config, auth: auth, http: http, clock: clock)
        return NanodeSession(
            config: config, keychain: keychain, auth: auth, api: api,
            deviceID: try DeviceIdentity.deviceID(keychain: keychain), socket: socket, clock: clock,
            storeRoot: storeRoot, options: options)
    }

    /// The stored session, when there is one: opens its store and makes the
    /// engine (not started).
    public func restore() async throws -> SignedIn? {
        guard let user = try await auth.restore() else { return nil }
        return try open(user)
    }

    /// Sign in with an email and password, then open the store and make the
    /// engine (not started). Another user's or server's cache is removed.
    public func signIn(email: String, password: String) async throws -> SignedIn {
        let user = try await auth.signIn(email: email, password: password)
        return try open(user)
    }

    private func open(_ user: SessionUser) throws -> SignedIn {
        try? Store.removeOtherStores(keeping: config, userID: user.userID, root: storeRoot)
        let store: Store
        do {
            store = try Store.open(config: config, userID: user.userID, root: storeRoot)
        } catch StoreError.unsupportedVersion {
            // Written by a newer build: it is a cache, so wipe and resync.
            try Store.removeStore(config: config, userID: user.userID, root: storeRoot)
            store = try Store.open(config: config, userID: user.userID, root: storeRoot)
        }
        api.attach(store: store)
        let engine = SyncEngine(
            config: config, auth: auth, api: api, store: store, deviceID: deviceID, socket: socket, clock: clock,
            options: options)
        return SignedIn(user: user, store: store, engine: engine)
    }

    /// Sign out on this device: `DELETE /v1/devices/{device_id}` (pushes
    /// stop; best effort), end the Supabase session, remove the Keychain
    /// session, close the socket and wipe the store. The `device_id` stays.
    public func signOut(_ signedIn: SignedIn) async {
        try? await api.deleteDevice(deviceID)
        await signedIn.engine.stop()
        await auth.signOut()
        api.attach(store: nil)
        try? signedIn.store.wipe()
    }

    /// After the session ended by itself (``EngineUpdate/sessionEnded(_:)``):
    /// wipe the store when the account is gone; keep it otherwise (signing
    /// in again as the same user reuses it).
    public func sessionEnded(_ signedIn: SignedIn, reason: SessionEndReason) async {
        await signedIn.engine.stop()
        if reason == .accountDeleting || reason == .signedOut {
            api.attach(store: nil)
            try? signedIn.store.wipe()
        }
    }

    /// Delete the account (`DELETE /v1/me` with a fresh token), then the
    /// same clean-up as signing out, without the device call.
    public func deleteAccount(_ signedIn: SignedIn) async throws {
        try await api.deleteAccount()
        await signedIn.engine.stop()
        await auth.end(.accountDeleting)
        api.attach(store: nil)
        try? signedIn.store.wipe()
    }
}
