import Foundation

/// Offline: a small framework of our own in a zip, a fetch that copies it, and a folder of our own to install into.
@main
struct ChromiumTests {
    static func check(_ ok: Bool, _ what: String) {
        if !ok { FileHandle.standardError.write(Data("FAIL: \(what)\n".utf8)); exit(1) }
    }
    @MainActor static func rejects(_ reason: ClientUpdater.Failure, _ what: String, _ action: () async throws -> Void) async {
        do { try await action(); check(false, what) } catch { check(error as? ClientUpdater.Failure == reason, "\(what): \(error)") }
    }

    @MainActor static func main() async throws {
        let sum = String(repeating: "AB", count: 32)
        let text = "version=158.0.7\r\nasset=VI-MP-chromium-158.0.7-macos-arm64.zip\nsize=12\nsha256=\(sum)\n"
        let wanted = Chromium.Wanted(text)
        check(wanted?.version == "158.0.7" && wanted?.size == 12 && wanted?.sha256 == sum.lowercased(), "a complete list is read")
        for (a, b) in [("size=12", "size=0"), ("size=12", "size=x"), ("asset=VI", "asset=../VI"), ("asset=VI", "asset=a/b"), ("arm64.zip", "arm64.pkg"),
                       ("version=158", "version=../158"), ("version=158.0.7", "version=.158"), ("sha256=AB", "sha256=A"), ("sha256=", "sum=")] {
            check(Chromium.Wanted(text.replacingOccurrences(of: a, with: b)) == nil, "refused: \(b)")
        }

        let fm = FileManager.default
        let dir = fm.temporaryDirectory.appendingPathComponent("vimp-chromium-test-" + UUID().uuidString, isDirectory: true)
        defer { try? fm.removeItem(at: dir) }
        let package = dir.appendingPathComponent("nui"), root = dir.appendingPathComponent("VI-MP/Chromium")
        let made = dir.appendingPathComponent("made/\(Chromium.framework)/Versions/A")
        for folder in [package, made.appendingPathComponent("Libraries"), made.appendingPathComponent("Resources")] {
            try fm.createDirectory(at: folder, withIntermediateDirectories: true)
        }
        for file in ["Chromium Embedded Framework", "Libraries/libcef_sandbox.dylib", "Resources/icudtl.dat"] {
            try Data(file.utf8).write(to: made.appendingPathComponent(file))
        }
        let top = made.deletingLastPathComponent().deletingLastPathComponent()
        try fm.createSymbolicLink(atPath: top.path + "/Versions/Current", withDestinationPath: "A")
        for item in ["Chromium Embedded Framework", "Libraries", "Resources"] {
            try fm.createSymbolicLink(atPath: top.path + "/" + item, withDestinationPath: "Versions/Current/" + item)
        }
        let zip = dir.appendingPathComponent("made.zip")
        let tool = try Process.run(URL(fileURLWithPath: "/usr/bin/ditto"), arguments: ["-c", "-k", "--keepParent", top.path, zip.path])
        tool.waitUntilExit()
        check(tool.terminationStatus == 0, "fixture zip")
        let size = try Disk.fileSize(zip, limit: .max), real = try Digest.file(zip, limit: size)

        func chromium(version: String = "158.0.7", sha256: String, from source: URL? = nil) throws -> Chromium {
            try "version=\(version)\nasset=c+\(version).zip\nsize=\(size)\nsha256=\(sha256)\n".write(to: package.appendingPathComponent("chromium.txt"), atomically: true, encoding: .utf8)
            guard let c = Chromium(package: package, release: "0.4.0-beta.4", root: root, fetch: { url, to, limit, progress in
                check(url.absoluteString == "https://github.com/VI-MP/VI-MP/releases/download/v0.4.0-beta.4/c%2B\(version).zip", "the address: \(url)")
                check(limit == size, "the limit is the listed size")
                progress(limit / 2)
                try FileManager.default.copyItem(at: source ?? zip, to: to)
                progress(limit)
            }) else { fatalError("no Chromium") }
            return c
        }
        let bad = try chromium(sha256: sum)
        check(bad.installed == nil, "nothing is there at first")
        await rejects(.hashMismatch, "another file's hash") { try await bad.install { _ in } }
        check(try fm.contentsOfDirectory(atPath: root.path).isEmpty && bad.installed == nil, "a refused download leaves nothing")

        try fm.createDirectory(at: root.appendingPathComponent(Scratch.prefix + "left"), withIntermediateDirectories: true)
        let good = try chromium(sha256: real)
        let place = try await good.install { _ in }
        check(place == good.installed && place.lastPathComponent == Chromium.framework, "installed")
        check(try fm.destinationOfSymbolicLink(atPath: place.path + "/Versions/Current") == "A", "links survive")
        check(try fm.contentsOfDirectory(atPath: root.path) == ["158.0.7"], "no leftovers")
        let again = try chromium(sha256: real, from: dir.appendingPathComponent("not there"))
        try await again.install { _ in }  // nothing to download: the missing source is never read

        let program = package.appendingPathComponent("vimp-nui-host.app/Contents/MacOS/vimp-nui-host")
        for folder in [program.deletingLastPathComponent(), package.appendingPathComponent("vimp-nui-host.app/Contents/Frameworks/Helper.app")] {
            try fm.createDirectory(at: folder, withIntermediateDirectories: true)
        }
        try Data("one".utf8).write(to: program)
        let whole = try good.host(in: package)
        for part in ["MacOS/vimp-nui-host", "Frameworks/Helper.app", "Frameworks/\(Chromium.framework)/Resources/icudtl.dat"] {
            check(fm.fileExists(atPath: whole.appendingPathComponent("Contents/" + part).path), "the host has \(part)")
        }
        check(try good.host(in: package) == whole, "made once")
        try Data("two".utf8).write(to: program)
        let other = try good.host(in: package)
        check(other != whole && !fm.fileExists(atPath: whole.path) && good.installed != nil, "another host replaces it")

        let newer = try chromium(version: "159.0.1", sha256: real)
        check(newer.installed == nil, "another version asks for its own")
        try await newer.install { _ in }
        check(try fm.contentsOfDirectory(atPath: root.path) == ["159.0.1"], "the older Chromium goes")
        try fm.removeItem(at: root.appendingPathComponent("159.0.1/\(Chromium.framework)/Versions/A/Resources/icudtl.dat"))
        check(newer.installed == nil, "an incomplete one is missing")
        try await newer.install { _ in }
        check(newer.installed != nil, "and is put back")
        check(Chromium(package: dir, release: "0.4.0") == nil, "a package without a list")
        print("Chromium download: ok")
    }
}
