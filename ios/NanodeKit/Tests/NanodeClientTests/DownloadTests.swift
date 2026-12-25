import Foundation
import NanodeProto
import Synchronization
import Testing

@testable import NanodeClient

/// A transport that streams a body in chunks, each released by the test
/// (when `gated`), and can cut it after some chunks.
final class ChunkedHTTP: HTTPTransport {
    let chunks: [Data]
    let status: Int
    let headers: [String: String]
    let failAfter: Int?
    let gated: Bool
    let gate = AsyncQueue<Int>()
    private let log = Mutex<[(URLRequest, Bool)]>([])

    init(chunks: [Data], status: Int = 200, headers: [String: String] = [:], failAfter: Int? = nil, gated: Bool = false)
    {
        self.chunks = chunks
        self.status = status
        self.headers = headers
        self.failAfter = failAfter
        self.gated = gated
    }

    var requests: [(URLRequest, Bool)] { log.withLock { $0 } }

    func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        throw URLError(.unsupportedURL)
    }

    /// Writes the chunks to a temporary file as they are released, as the
    /// system's download task does; removes it when cut or cancelled.
    func download(_ request: URLRequest, followRedirects: Bool) async throws -> (URL, HTTPURLResponse) {
        log.withLock { $0.append((request, followRedirects)) }
        let response = HTTPURLResponse(
            url: request.url!, statusCode: status, httpVersion: "HTTP/1.1", headerFields: headers)!
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("chunked-\(UUID())")
        FileManager.default.createFile(atPath: file.path, contents: nil)
        temp.withLock { $0 = file }
        let handle = try FileHandle(forWritingTo: file)
        do {
            for (i, chunk) in chunks.enumerated() {
                if gated { _ = try await gate.pop() }
                try Task.checkCancellation()
                if i == failAfter { throw URLError(.networkConnectionLost) }
                try handle.write(contentsOf: chunk)
            }
            try handle.close()
        } catch {
            try? handle.close()
            try? FileManager.default.removeItem(at: file)
            throw error
        }
        return (file, response)
    }

    private let temp = Mutex<URL?>(nil)
    /// The temporary file of the last download.
    var temporaryFile: URL? { temp.withLock { $0 } }
}

@Suite struct DownloadTests {
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("nanode-download-\(UUID())")
    let url = Secret("http://storage.test/object?X-Amz-Signature=deadbeef")

    init() throws {
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    }

    func api(_ http: any HTTPTransport) -> APIClient {
        let config = ServerConfig(
            nanodeURL: URL(string: "http://nanode.test")!, supabaseURL: URL(string: "http://supabase.test")!,
            publishableKey: "k")
        let auth = AuthSession(config: config, keychain: InMemoryKeychain(), http: http, clock: InstantClock())
        return APIClient(config: config, auth: auth, http: http, clock: InstantClock())
    }

    func size(_ file: URL) -> Int? {
        (try? FileManager.default.attributesOfItem(atPath: file.path)[.size] as? Int) ?? nil
    }

    func chunk(_ byte: UInt8, _ n: Int = 1000) -> Data { Data(repeating: byte, count: n) }

    func exists(_ file: URL) -> Bool { FileManager.default.fileExists(atPath: file.path) }

    /// The body goes to a temporary file as it comes; the destination gets
    /// it only once whole (an older file there stays until then).
    @Test func theBodyReplacesTheDestinationOnlyWhenWhole() async throws {
        let http = ChunkedHTTP(
            chunks: [chunk(1), chunk(2), chunk(3)], headers: ["Content-Type": "video/mp4"], gated: true)
        let api = api(http)
        let file = dir.appendingPathComponent("a.mp4")
        try Data("old".utf8).write(to: file)
        let url = url
        let download = Task { try await api.download(url, to: file) }
        http.gate.push(0)
        http.gate.push(0)
        try await eventually("two chunks in the temporary file") {
            http.temporaryFile.flatMap { self.size($0) } == 2000
        }
        #expect(try Data(contentsOf: file) == Data("old".utf8))
        http.gate.push(0)
        let (bytes, mime) = try await download.value
        #expect(bytes == 3000)
        #expect(mime == "video/mp4")
        #expect(try Data(contentsOf: file) == chunk(1) + chunk(2) + chunk(3))
        #expect(!exists(http.temporaryFile!))
        #expect(try FileManager.default.contentsOfDirectory(atPath: dir.path) == ["a.mp4"])
        let (request, followRedirects) = try #require(http.requests.first)
        #expect(request.value(forHTTPHeaderField: "Authorization") == nil)
        #expect(request.allHTTPHeaderFields?.isEmpty ?? true)
        #expect(followRedirects)
    }

    @Test func aCutLeavesTheDestinationAlone() async throws {
        let http = ChunkedHTTP(chunks: [chunk(1), chunk(2), chunk(3)], failAfter: 2)
        let file = dir.appendingPathComponent("b")
        try Data("old".utf8).write(to: file)
        let error = await #expect(throws: APIError.self) { try await api(http).download(url, to: file) }
        #expect(error?.code == .clientNetwork)
        #expect(!String(describing: error).contains("deadbeef"))
        #expect(try Data(contentsOf: file) == Data("old".utf8))
        #expect(!exists(http.temporaryFile!))
        let fresh = dir.appendingPathComponent("b2")
        await #expect(throws: APIError.self) { try await api(http).download(url, to: fresh) }
        #expect(!exists(fresh))
    }

    @Test func overTheCapLeavesNoFile() async throws {
        let file = dir.appendingPathComponent("c")
        let streamed = ChunkedHTTP(chunks: [chunk(1), chunk(2), chunk(3)])
        let error = await #expect(throws: APIError.self) {
            try await api(streamed).download(url, to: file, maxBytes: 2500)
        }
        #expect(error?.code == .payloadTooLarge)
        #expect(!exists(file))
        #expect(!exists(streamed.temporaryFile!))
        let declared = ChunkedHTTP(chunks: [chunk(1)], headers: ["Content-Length": "5000"])
        await #expect(throws: APIError.self) { try await api(declared).download(url, to: file, maxBytes: 2500) }
        #expect(!exists(file))
        let exact = ChunkedHTTP(chunks: [chunk(1), chunk(2)])
        #expect(try await api(exact).download(url, to: file, maxBytes: 2000).bytes == 2000)
    }

    @Test func aRefusalLeavesNoFile() async throws {
        let file = dir.appendingPathComponent("d")
        let http = ChunkedHTTP(chunks: [Data("<Error>NoSuchKey</Error>".utf8)], status: 404)
        let error = await #expect(throws: APIError.self) { try await api(http).download(url, to: file) }
        #expect(error?.status == 404)
        #expect(error?.code.rawValue == "download_failed")
        #expect(!exists(file))
        #expect(!exists(http.temporaryFile!))
    }

    @Test func cancellingLeavesTheDestinationAlone() async throws {
        let http = ChunkedHTTP(chunks: [chunk(1), chunk(2), chunk(3)], gated: true)
        let api = api(http)
        let file = dir.appendingPathComponent("e")
        try Data("old".utf8).write(to: file)
        let url = url
        let download = Task { try await api.download(url, to: file) }
        http.gate.push(0)
        try await eventually("one chunk in") { http.temporaryFile.flatMap { self.size($0) } == 1000 }
        download.cancel()
        http.gate.push(0)
        let result = await download.result
        #expect((try? result.get()) == nil)
        #expect(try Data(contentsOf: file) == Data("old".utf8))
        #expect(!exists(http.temporaryFile!))
    }

    /// A failure to put the file in place is the store's, not the network's.
    @Test func aDestinationThatCannotBeWrittenIsAStoreError() async throws {
        let http = ChunkedHTTP(chunks: [chunk(1)])
        let file = dir.appendingPathComponent("missing-folder/f")
        let error = await #expect(throws: APIError.self) { try await api(http).download(url, to: file) }
        #expect(error?.code == .clientStore)
        #expect(!exists(http.temporaryFile!))
    }
}
