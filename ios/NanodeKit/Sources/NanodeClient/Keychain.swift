import Foundation
import NanodeProto
import Security
import Synchronization

/// Where the session and the `device_id` are kept. Only these two things;
/// never in the database or in files.
public protocol KeychainStore: Sendable {
    /// The item's bytes, or `nil` when there is none.
    func read(_ account: String) throws -> Data?
    /// Create or replace the item, in one step (the old value stays if the
    /// write fails).
    func write(_ account: String, _ data: Data) throws
    /// Remove the item; no error when there is none.
    func delete(_ account: String) throws
}

/// A Keychain error: the `OSStatus`.
public struct KeychainError: Error, Hashable, Sendable, CustomStringConvertible {
    public var status: OSStatus
    public init(status: OSStatus) { self.status = status }
    public var description: String { "Keychain error \(status)" }
}

/// The system Keychain: generic password items of `service`, accessible
/// after the first unlock on this device only (never in a backup restored
/// elsewhere, so a reconnect in the background can read them), never
/// synchronised, in the data-protection keychain.
public struct SystemKeychain: KeychainStore {
    public let service: String
    /// The app group whose members share the items; nil for this app's own.
    public let accessGroup: String?

    public init(service: String = "dev.nanode.app", accessGroup: String? = nil) {
        self.service = service
        self.accessGroup = accessGroup
    }

    private func base(_ account: String) -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecAttrSynchronizable as String: kCFBooleanFalse as Any,
            kSecUseDataProtectionKeychain as String: true,
        ]
        if let accessGroup { query[kSecAttrAccessGroup as String] = accessGroup }
        return query
    }

    public func read(_ account: String) throws -> Data? {
        var query = base(account)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var out: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &out)
        switch status {
        case errSecSuccess: return out as? Data
        case errSecItemNotFound: return nil
        default: throw KeychainError(status: status)
        }
    }

    public func write(_ account: String, _ data: Data) throws {
        // Update in place first: a delete followed by an add would lose the
        // session (and its single-use refresh token) if the add failed.
        let attributes: [String: Any] = [
            kSecValueData as String: data,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]
        let status = SecItemUpdate(base(account) as CFDictionary, attributes as CFDictionary)
        switch status {
        case errSecSuccess:
            return
        case errSecItemNotFound:
            var add = base(account)
            add.merge(attributes) { _, new in new }
            let added = SecItemAdd(add as CFDictionary, nil)
            guard added == errSecSuccess else { throw KeychainError(status: added) }
        default:
            throw KeychainError(status: status)
        }
    }

    public func delete(_ account: String) throws {
        let status = SecItemDelete(base(account) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw KeychainError(status: status) }
    }
}

/// A Keychain in memory, for tests and previews. `failWrites` makes every
/// write fail, to test what happens then.
public final class InMemoryKeychain: KeychainStore {
    private let items = Mutex<[String: Data]>([:])
    private let failing = Mutex(false)

    public init(_ items: [String: Data] = [:]) {
        self.items.withLock { $0 = items }
    }

    public var failWrites: Bool {
        get { failing.withLock { $0 } }
        set { failing.withLock { $0 = newValue } }
    }

    public func read(_ account: String) throws -> Data? { items.withLock { $0[account] } }

    public func write(_ account: String, _ data: Data) throws {
        if failWrites { throw KeychainError(status: errSecIO) }
        items.withLock { $0[account] = data }
    }

    public func delete(_ account: String) throws { items.withLock { _ = $0.removeValue(forKey: account) } }

    /// Every account held.
    public var accounts: [String] { items.withLock { Array($0.keys).sorted() } }
}

/// This install's `device_id`: a lower-cased UUID made once and kept in the
/// Keychain (this device only, so it is never restored onto a second phone,
/// where it would close this one's socket with 4409).
public enum DeviceIdentity {
    static let account = "device_id"

    public static func deviceID(keychain: any KeychainStore) throws -> String {
        if let data = try keychain.read(account), let text = String(data: data, encoding: .utf8),
            let id = UUIDString(text.trimmingCharacters(in: .whitespacesAndNewlines))
        {
            return id.rawValue
        }
        let id = newLowercasedUUID()
        try keychain.write(account, Data(id.utf8))
        return id
    }
}
