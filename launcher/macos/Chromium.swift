import Foundation

/// Chromium for servers' pages (launcher/macos/nui): about 350 MB that change only when VI:MP moves to another
/// Chromium, so a release carries it in a zip of its own and the launcher downloads it once, before the first game.
/// There is no other engine: without it nothing is played.
///
/// `chromium.txt` comes inside the app and names the zip with its size and SHA-256, as on Windows (cli/src/chromium.rs).
actor Chromium {
    struct Wanted: Equatable, Sendable {
        let version: String
        let asset: String
        let size: Int64
        let sha256: String

        init?(_ text: String) {
            var values: [String: String] = [:]
            for line in text.split(whereSeparator: \.isNewline) {
                let pair = line.split(separator: "=", maxSplits: 1).map { $0.trimmingCharacters(in: .whitespaces) }
                if pair.count == 2 { values[pair[0]] = pair[1] }
            }
            func plain(_ key: String) -> String? {
                guard let v = values[key], !v.isEmpty, v.first != ".", !v.contains(".."), v.utf8.count <= 100,
                      v.range(of: "^[A-Za-z0-9._+-]+$", options: .regularExpression) != nil else { return nil }
                return v
            }
            guard let version = plain("version"), let asset = plain("asset"), asset.hasSuffix(".zip"),
                  let size = values["size"].flatMap({ Int64($0) }), size > 0, size <= 1024 * 1024 * 1024,
                  let sum = values["sha256"].flatMap({ try? Digest.plain($0) }) else { return nil }
            (self.version, self.asset, self.size, self.sha256) = (version, asset, size, sum)
        }
    }

    typealias Fetch = @Sendable (URL, URL, Int64, @escaping @Sendable (Int64) -> Void) async throws -> Void
    static let framework = "Chromium Embedded Framework.framework"
    private static let needed = ["Chromium Embedded Framework", "Libraries/libcef_sandbox.dylib", "Resources/icudtl.dat"]

    nonisolated let wanted: Wanted
    private nonisolated let root: URL
    private let address: URL
    private let fetch: Fetch
    private var working = false

    /// `package`: the app's nui folder. This version's own release carries the zip.
    init?(package: URL, release: String) {
        self.init(package: package, release: release,
                  root: FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
                    .appendingPathComponent("VI-MP/Chromium", isDirectory: true),
                  fetch: { try await ReleaseDownload.fetch($0, to: $1, limit: $2, patience: 6 * 3600, tries: 4, progress: $3) })
    }

    /// Explicit dependency injection for fixture tests; the app never accepts a network override.
    init?(package: URL, release: String, root: URL, fetch: @escaping Fetch) {
        guard let text = try? String(contentsOf: package.appendingPathComponent("chromium.txt"), encoding: .utf8),
              let wanted = Wanted(text),
              let name = wanted.asset.addingPercentEncoding(withAllowedCharacters: .alphanumerics.union(.init(charactersIn: "-._"))),
              let address = URL(string: "https://github.com/VI-MP/VI-MP/releases/download/v\(release)/\(name)") else { return nil }
        self.wanted = wanted
        self.root = root
        self.address = address
        self.fetch = fetch
    }

    private static func complete(_ framework: URL) -> Bool {
        needed.allSatisfy { FileManager.default.fileExists(atPath: framework.appendingPathComponent($0).path) }
    }

    /// The framework this version needs, once it is here. A version's folder only gets its name when it is whole.
    nonisolated var installed: URL? {
        let framework = root.appendingPathComponent(wanted.version, isDirectory: true).appendingPathComponent(Self.framework, isDirectory: true)
        return Self.complete(framework) ? framework : nil
    }

    /// The page host of `package` with this Chromium in it. Chromium's sandbox only lets its processes read inside the
    /// program they belong to, so the framework cannot stay outside; the host was signed with it (nui/build-host.sh).
    /// Made once for each host. On the Mac's own file system the copies share their bytes with the originals.
    nonisolated func host(in package: URL) throws -> URL {
        guard let framework = installed else { throw ClientUpdater.Failure.unsafeStorage }
        let fm = FileManager.default
        let source = package.appendingPathComponent("vimp-nui-host.app", isDirectory: true)
        // The program's signature covers everything else in its bundle.
        let sum = try Digest.file(source.appendingPathComponent("Contents/MacOS/vimp-nui-host"), limit: 64 * 1024 * 1024)
        let home = root.appendingPathComponent(wanted.version, isDirectory: true)
        let place = home.appendingPathComponent("host-" + sum.prefix(16), isDirectory: true)
        let app = place.appendingPathComponent("vimp-nui-host.app", isDirectory: true)
        let inside = "Contents/Frameworks/" + Self.framework
        if Self.complete(app.appendingPathComponent(inside)) { return app }
        for old in try fm.contentsOfDirectory(atPath: home.path) where old != Self.framework {
            try fm.removeItem(at: home.appendingPathComponent(old))  // of another VI:MP, or half made
        }
        let staging = try Scratch.make(in: home)
        defer { try? fm.removeItem(at: staging) }
        let copy = staging.appendingPathComponent("vimp-nui-host.app", isDirectory: true)
        try fm.copyItem(at: source, to: copy)
        try fm.copyItem(at: framework, to: copy.appendingPathComponent(inside))
        try fm.moveItem(at: staging, to: place)
        return app
    }

    /// Downloads, checks and puts in place. `progress` gets the bytes that are here so far.
    @discardableResult
    func install(progress: @escaping @Sendable (Int64) -> Void) async throws -> URL {
        if let installed { return installed }
        guard !working else { throw ClientUpdater.Failure.busy }
        working = true
        defer { working = false }
        let fm = FileManager.default
        try Disk.directory(root.deletingLastPathComponent(), create: true)
        try Disk.directory(root, create: true)
        for old in (try? fm.contentsOfDirectory(atPath: root.path)) ?? [] where old.hasPrefix(Scratch.prefix) {
            try? fm.removeItem(at: root.appendingPathComponent(old))  // of a launcher that was closed half way
        }
        let staging = try Scratch.make(in: root)
        defer { try? fm.removeItem(at: staging) }
        let zip = staging.appendingPathComponent("chromium.zip")
        try await fetch(address, zip, wanted.size, progress)
        try Task.checkCancellation()
        guard try Digest.file(zip, limit: wanted.size, exact: true) == wanted.sha256 else { throw ClientUpdater.Failure.hashMismatch }

        // Every byte is the release's own from here on. ditto keeps the links and modes a signed framework needs.
        let files = staging.appendingPathComponent("files", isDirectory: true)
        let status = try await Self.unzip(zip, to: files)
        guard status == 0, Self.complete(files.appendingPathComponent(Self.framework)) else { throw ClientUpdater.Failure.unsafeArchive }
        let place = root.appendingPathComponent(wanted.version, isDirectory: true)
        if try Disk.exists(place) { try fm.removeItem(at: place) }
        try fm.moveItem(at: files, to: place)
        for old in (try? fm.contentsOfDirectory(atPath: root.path)) ?? [] where old != wanted.version && !old.hasPrefix(".") {
            try? fm.removeItem(at: root.appendingPathComponent(old))  // the Chromium of an earlier VI:MP
        }
        guard let installed else { throw ClientUpdater.Failure.unsafeStorage }
        return installed
    }

    private static func unzip(_ zip: URL, to folder: URL) async throws -> Int32 {
        try await withCheckedThrowingContinuation { done in
            let tool = Process()
            tool.executableURL = URL(fileURLWithPath: "/usr/bin/ditto")
            tool.arguments = ["-x", "-k", zip.path, folder.path]
            tool.standardOutput = FileHandle.nullDevice
            tool.standardError = FileHandle.nullDevice
            tool.terminationHandler = { done.resume(returning: $0.terminationStatus) }
            do { try tool.run() } catch {
                tool.terminationHandler = nil
                done.resume(throwing: error)
            }
        }
    }
}
