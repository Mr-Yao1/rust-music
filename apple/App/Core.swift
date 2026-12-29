import Foundation
import AVFoundation
import Security

typealias Object = [String: Any]
extension Dictionary where Key == String, Value == Any {
    func str(_ k: String) -> String { self[k] as? String ?? "" }
    func int(_ k: String) -> Int { self[k] as? Int ?? 0 }
    func flag(_ k: String) -> Bool { self[k] as? Bool ?? false }
    func rows(_ k: String) -> [Object] { self[k] as? [Object] ?? [] }
}
struct MusicError: LocalizedError {
    var text: String
    var errorDescription: String? { text }
}
enum Core {
    static let fm = FileManager.default
    static let base = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("RustMusic", isDirectory: true)
    static let root = base.appendingPathComponent("library", isDirectory: true)
    static let originals = root.appendingPathComponent("local", isDirectory: true)
    static let temp = base.appendingPathComponent("cache", isDirectory: true)
    static let transfers = DispatchQueue(label: "music.exports", qos: .utility)
    static let network: OperationQueue = {
        let queue = OperationQueue()
        queue.name = "music.source"
        queue.qualityOfService = .userInitiated
        queue.maxConcurrentOperationCount = 2
        return queue
    }()
    static let rates = [320,256,192,128]
    static func call(_ op: String, _ args: Object = [:]) -> Object {
        let body: Object = ["op": op, "arg": args]
        guard let bytes = try? JSONSerialization.data(withJSONObject: body),
              let json = String(data: bytes, encoding: .utf8),
              let ptr = json.withCString({ rm_call($0) }) else { return ["error": "请求失败"] }
        defer { rm_free(ptr) }
        return (try? JSONSerialization.jsonObject(with: Data(String(cString: ptr).utf8))) as? Object ?? ["error":"响应格式错误"]
    }
    static func start() -> Object {
        do {
            for d in [originals,temp] { try fm.createDirectory(at: d, withIntermediateDirectories: true) }
            let state = call("init",["key":root.path])
            LibraryVault.restore()
            return state
        } catch { return ["error":error.localizedDescription] }
    }
    static func add(_ urls: [URL]) throws {
        var items = [Object]()
        for source in urls {
            let scoped = source.startAccessingSecurityScopedResource()
            defer { if scoped { source.stopAccessingSecurityScopedResource() } }
            let name = UUID().uuidString + "." + source.pathExtension
            let dest = originals.appendingPathComponent(name)
            try fm.copyItem(at:source,to:dest)
            let duration = (try? AVAudioPlayer(contentsOf: dest).duration) ?? 0
            let meta = AVURLAsset(url:dest).commonMetadata
            func field(_ key: AVMetadataKey) -> String? {
                meta.first(where: { $0.commonKey == key })?.stringValue
            }
            items.append(["uri":"local://"+name, "title":field(.commonKeyTitle) ?? source.deletingPathExtension().lastPathComponent, "artist":field(.commonKeyArtist) ?? "本地音乐", "album":field(.commonKeyAlbumName) ?? "", "duration":Int(duration * 1000)])
        }
        let response = call("local",["items":items])
        if !response.str("error").isEmpty { throw MusicError(text:response.str("error")) }
    }
    static var standardFolder: URL {
        #if os(macOS)
        return fm.urls(for:.downloadsDirectory,in:.userDomainMask)[0].appendingPathComponent("Rust Music")
        #else
        return fm.urls(for:.documentDirectory,in:.userDomainMask)[0].appendingPathComponent("Downloads")
        #endif
    }
    static func selectedFolder() throws -> URL {
        guard let data = UserDefaults.standard.data(forKey:"downloadBookmark") else { return standardFolder }
        var stale = false
        let url = try URL(resolvingBookmarkData:data,options:[],relativeTo:nil,bookmarkDataIsStale:&stale)
        if stale { throw MusicError(text:"请重新选择下载目录") }
        return url
    }
    static func setFolder(_ url: URL) throws {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        let bookmark = try url.bookmarkData(options:.minimalBookmark,includingResourceValuesForKeys:nil,relativeTo:nil)
        UserDefaults.standard.set(bookmark,forKey:"downloadBookmark")
    }
    static func download(_ song: Object, rate: Int, directory: URL) throws -> String {
        let token = UUID().uuidString
        let src = temp.appendingPathComponent(token+".input")
        let dst = temp.appendingPathComponent(token+".out")
        defer { try? fm.removeItem(at:src); try? fm.removeItem(at:dst) }
        if song.str("platform") == "Local" && !song.str("id").hasPrefix("peer://") {
            let path = call("audio",song).str("uri")
            guard !path.isEmpty else { throw MusicError(text:"本地文件不可用") }
            try fm.copyItem(at:URL(fileURLWithPath:path),to:src)
        } else { try Data().write(to:src) }
        try Data().write(to:dst)
        let r = call("export",["source":src.path,"target":dst.path,"song":song,"kbps":rate])
        guard r.flag("ok") else { throw MusicError(text:r.str("error")) }
        let scoped = directory.startAccessingSecurityScopedResource()
        defer { if scoped { directory.stopAccessingSecurityScopedResource() } }
        try fm.createDirectory(at:directory,withIntermediateDirectories:true)
        let stem = String((song.str("artist")+" - "+song.str("title")).prefix(48))
            .replacingOccurrences(of:"/",with:"_").replacingOccurrences(of:":",with:"_")
        for n in 0..<1000 {
            let name = stem + (n == 0 ? "" : " (\(n))") + (rate == 0 ? ".flac" : ".mp3")
            let file = directory.appendingPathComponent(name)
            if fm.fileExists(atPath:file.path) { continue }
            try fm.copyItem(at:dst,to:file)
            return name
        }
        throw MusicError(text:"同名文件过多")
    }
}

enum LibraryVault {
    static let names = ["Navidrome", "Jellyfin", "自定义 HTTPS 曲库"]
    private static func query(_ index:Int) -> [String:Any] {
        [kSecClass as String:kSecClassGenericPassword,
         kSecAttrService as String:(Bundle.main.bundleIdentifier ?? "RustMusic") + ".libraries",
         kSecAttrAccount as String:names[index]]
    }
    static func restore() {
        for i in names.indices {
            var req = query(i)
            req[kSecReturnData as String] = true
            req[kSecMatchLimit as String] = kSecMatchLimitOne
            var item:CFTypeRef?
            guard SecItemCopyMatching(req as CFDictionary,&item) == errSecSuccess,
                  let bytes = item as? Data,
                  let obj = (try? JSONSerialization.jsonObject(with:bytes)) as? Object else {continue}
            _ = Core.call("library_restore",obj)
        }
    }
    static func save(_ index:Int,_ url:String,_ key:String) -> String {
        let args:Object = ["i":index,"url":url,"key":key]
        let checked = Core.call("library_test",args)
        guard checked.flag("ok") else { return checked.str("error") }
        let q = query(index)
        var status:OSStatus
        if url.isEmpty {
            status = SecItemDelete(q as CFDictionary)
            if status == errSecItemNotFound {status = errSecSuccess}
        } else {
            guard let bytes = try? JSONSerialization.data(withJSONObject:args) else {return "配置无效"}
            let attrs:[String:Any] = [kSecValueData as String:bytes,kSecAttrAccessible as String:kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly]
            status = SecItemUpdate(q as CFDictionary,attrs as CFDictionary)
            if status == errSecItemNotFound {
                status = SecItemAdd(q.merging(attrs){_,new in new} as CFDictionary,nil)
            }
        }
        guard status == errSecSuccess else {return "无法更新钥匙串，请检查访问权限"}
        return Core.call("library_restore",args).str("error")
    }
}
