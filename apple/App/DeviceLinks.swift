import SwiftUI
import Combine
import Foundation
import Network
import Security
import UniformTypeIdentifiers
import Darwin

// The Keychain item is deliberately excluded from device-to-device migration.
private enum DeviceKey {
    static func restore() -> String {
        let query: Object = [
            kSecClass as String:kSecClassGenericPassword,
            kSecAttrService as String:(Bundle.main.bundleIdentifier ?? "RustMusic") + ".devices",
            kSecAttrAccount as String:"identity-v1"
        ]
        var request = query
        request[kSecReturnData as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitOne
        var value: CFTypeRef?
        let status = SecItemCopyMatching(request as CFDictionary, &value)
        var data = Data()
        defer { data.resetBytes(in: 0..<data.count) }
        if status == errSecItemNotFound {
            data = Data(count:32)
            let result = data.withUnsafeMutableBytes { (buf: UnsafeMutableRawBufferPointer) -> OSStatus in
                SecRandomCopyBytes(kSecRandomDefault,32,buf.baseAddress!)
            }
            guard result == errSecSuccess else { return "无法生成设备密钥" }
            var item = query
            item[kSecValueData as String] = data
            item[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
            guard SecItemAdd(item as CFDictionary,nil) == errSecSuccess else { return "无法安全保存设备密钥" }
        } else if status == errSecSuccess, let bytes = value as? Data, bytes.count == 32 {
            data = bytes
        } else { return "无法从钥匙串解锁设备" }
        let key = data.map { String(format:"%02x",Int($0)) }.joined()
        return Core.call("peer",["action":"identity","key":key]).str("error")
    }
}

// Both networks share the path monitor. Only private links open the Keychain.
final class DeviceRuntime {
    static let shared = DeviceRuntime()
    private let publicDevices = NearbyDevices(mesh:true)
    private var lanCheck: Timer?
    private var listenerChecks = 0
    private var monitor: NWPathMonitor?
    private var power: NSObjectProtocol?
    private var foreground = false
    private var local = false
    private var unlocked = false
    private(set) var error = ""
    private func environment() {
        let low = ProcessInfo.processInfo.isLowPowerModeEnabled
        let state = Core.call("peer",["action":"env","foreground":foreground,"wifi":local,"low":low])
        listenerChecks = 0
        syncPublicDevices(state["mesh_lan"] == nil ? Core.call("peer") : state)
    }
    func syncPublicDevices(_ state:Object) {
        lanCheck?.invalidate()
        lanCheck = nil
        guard foreground, state.flag("mesh_enabled") else {
            publicDevices.stop()
            return
        }
        #if os(iOS)
        guard local && !ProcessInfo.processInfo.isLowPowerModeEnabled else {
            publicDevices.stop()
            return
        }
        #endif
        publicDevices.update(state)
        // Listener startup is asynchronous. Recheck when the settings panel is closed too.
        if state.flag("mesh_lan") { listenerChecks = 0 }
        else { listenerChecks = min(4,listenerChecks + 1) }
        let delay: TimeInterval = (1...3).contains(listenerChecks) ? 1.5 : 20
        lanCheck = Timer.scheduledTimer(withTimeInterval:delay,repeats:false) { [weak self] _ in
            self?.syncPublicDevices(Core.call("peer"))
        }
    }
    func setForeground(_ active:Bool) {
        #if os(iOS)
        foreground = active
        #else
        foreground = true
        #endif
        guard foreground else {
            if monitor != nil { environment() }
            return
        }
        let state = Core.call("peer")
        if state.flag("enabled") || state.flag("mesh_enabled") {
            _ = start(privateLinks:state.flag("enabled"))
        }
    }
    func start(privateLinks:Bool) -> Bool {
        environment()
        if monitor == nil {
            let m = NWPathMonitor()
            monitor = m
            m.pathUpdateHandler = { [weak self,weak m] path in
                let isLocal = path.status == .satisfied &&
                    (path.usesInterfaceType(.wifi) || path.usesInterfaceType(.wiredEthernet))
                DispatchQueue.main.async {
                    guard let self = self, let m = m, self.monitor === m else { return }
                    self.local = isLocal
                    self.environment()
                }
            }
            m.start(queue:DispatchQueue(label:"music.devices.network"))
            power = NotificationCenter.default.addObserver(forName:.NSProcessInfoPowerStateDidChange,object:nil,queue:.main) { [weak self] _ in
                self?.environment()
            }
        }
        if privateLinks && !unlocked {
            error = DeviceKey.restore()
            guard error.isEmpty else { return false }
            unlocked = true
        }
        return true
    }
    func stopIfIdle(_ state:Object) {
        syncPublicDevices(state)
        guard !state.flag("mesh_enabled"), !state.flag("enabled") else { return }
        monitor?.cancel()
        monitor = nil
        local = false
        if let token = power { NotificationCenter.default.removeObserver(token) }
        power = nil
    }
}

private final class NearbyDevices: NSObject, ObservableObject, NetServiceBrowserDelegate, NetServiceDelegate {
    @Published var warning = ""
    private var ad: NetService?
    private var search: NetServiceBrowser?
    private var pending = [String: NetService]()
    private let mesh: Bool
    private var runningName = ""
    private var retryAfter = Date.distantPast
    init(mesh:Bool = false) {
        self.mesh = mesh
        super.init()
    }
    func update(_ state:Object) {
        let name: String
        let port: Int32
        let kind: String
        if mesh {
            guard state.flag("mesh_lan") else { stop();return }
            guard runningName.isEmpty, Date() >= retryAfter else { return }
            let token = UUID().uuidString.replacingOccurrences(of:"-",with:"").lowercased()
            name = "RMP-" + String(token.prefix(16))
            port = 49157
            kind = "_rmpub1._tcp."
        } else {
            guard state.flag("active"), state.int("pairing") > 0 else { stop();return }
            name = state.str("name")
            guard runningName != name else { return }
            port = Int32(state.int("port"))
            kind = "_rustmusic._tcp."
        }
        stop()
        runningName = name
        warning = ""
        let service = NetService(domain:"local.",type:kind,name:name,port:port)
        ad = service
        service.delegate = self
        service.publish()
        let browser = NetServiceBrowser()
        search = browser
        browser.delegate = self
        browser.searchForServices(ofType:kind,inDomain:"local.")
    }
    func stop() {
        ad?.stop()
        search?.stop()
        for service in pending.values { service.stop() }
        pending.removeAll()
        search = nil
        ad = nil
        runningName = ""
    }
    func netServiceBrowser(_ browser: NetServiceBrowser, didFind service: NetService, moreComing: Bool) {
        guard browser === search, service.name != ad?.name,
              pending.count < 32, pending[service.name] == nil else { return }
        pending[service.name] = service
        service.delegate = self
        service.resolve(withTimeout: 5)
    }
    func netServiceBrowser(_ browser: NetServiceBrowser, didRemove service: NetService, moreComing: Bool) {
        if browser === search { pending.removeValue(forKey:service.name)?.stop() }
    }
    func netServiceBrowser(_ browser: NetServiceBrowser, didNotSearch errorDict: [String : NSNumber]) {
        if browser === search { failed("发现失败，请检查本地网络权限或输入对方地址。") }
    }
    func netService(_ sender: NetService, didNotPublish errorDict: [String : NSNumber]) {
        if sender === ad { failed("无法广播设备，可尝试手动连接。") }
    }
    private func failed(_ message:String) {
        if mesh {
            retryAfter = Date().addingTimeInterval(60)
            stop()
        } else { warning = message }
    }
    func netService(_ sender: NetService, didNotResolve errorDict: [String : NSNumber]) {
        if pending[sender.name] === sender { pending.removeValue(forKey:sender.name) }
    }
    func netServiceDidResolveAddress(_ sender: NetService) {
        guard pending[sender.name] === sender, sender.port >= 1024, sender.port <= 65535 else { return }
        guard !mesh || sender.port == 49157 else { return }
        for address in (sender.addresses ?? []).prefix(16) {
            guard address.count >= MemoryLayout<sockaddr_in>.size else { continue }
            var ip = sockaddr_in()
            _ = withUnsafeMutableBytes(of:&ip) { dest in
                address.copyBytes(to:dest)
            }
            guard ip.sin_family == sa_family_t(AF_INET) else { continue }
            var buffer = [CChar](repeating:0,count:Int(INET_ADDRSTRLEN))
            guard inet_ntop(AF_INET,&ip.sin_addr,&buffer,socklen_t(INET_ADDRSTRLEN)) != nil else { continue }
            let endpoint = String(cString:buffer) + ":" + String(sender.port)
            if mesh {
                _ = Core.call("peer",["action":"mesh_found","id":endpoint])
            } else {
                _ = Core.call("peer",["action":"found","name":sender.name,"id":endpoint])
            }
        }
    }
}

struct DeviceSettings:View {
    @ObservedObject var p:Player
    @State private var visible = false
    var body:some View {
        HStack {
            Label("设备互联",systemImage:"ipad.and.iphone")
            Spacer()
            Button("管理"){visible = true}.buttonStyle(.bordered)
        }.panel()
        .sheet(isPresented:$visible) {
            DevicePanel(p:p)
                #if os(macOS)
                .frame(minWidth:500,idealWidth:610,minHeight:520,idealHeight:680)
                #endif
        }
    }
}

private struct DevicePanel:View {
    @ObservedObject var p:Player
    @StateObject private var nearby = NearbyDevices()
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var phase
    @State private var state = Object()
    @State private var address = ""
    @State private var name = ""
    @State private var notice = ""
    @State private var managing = ""
    @State private var peerAddress = ""
    @State private var picking = false
    @State private var adding = false
    @State private var confirmShare = false
    @State private var confirmRemove = false
    @State private var removeAction = Object()
    private let pulse = Timer.publish(every:1,on:.main,in:.common).autoconnect()
    private func bytes(_ n:Int) -> String { ByteCountFormatter.string(fromByteCount:Int64(n),countStyle:.file) }
    private func run(_ action:String = "state", _ args:Object = [:]) {
        if action != "state" {notice = ""}
        var payload = args
        payload["action"] = action
        let reply = Core.call("peer",payload)
        if !reply.str("error").isEmpty {notice = reply.str("error");return}
        state = reply
        if phase == .active { nearby.update(reply) } else { nearby.stop() }
    }
    private func toggle(_ title:String,_ key:String) -> some View {
        Toggle(title,isOn:Binding(get:{state.flag(key)},set:{on in
            let primary = key == "enabled" || key == "mesh_enabled"
            if primary && on && !DeviceRuntime.shared.start(privateLinks:key == "enabled") {
                notice = DeviceRuntime.shared.error
                DeviceRuntime.shared.stopIfIdle(state)
                return
            }
            run(key,["on":on])
            if primary { DeviceRuntime.shared.stopIfIdle(state) }
        })).toggleStyle(.switch).panel()
    }
    private var publicMesh:some View {
        VStack(alignment:.leading,spacing:8) {
            toggle("公共 P2P 加速","mesh_enabled")
            VStack(alignment:.leading,spacing:5) {
                Text("\(state.str("mesh_status"))  ·  可用节点 \(state.int("mesh_peers"))")
                    .font(.headline)
                    .foregroundStyle(state.flag("mesh_enabled") ? Color.accentColor : Color.secondary)
                Text("本次传输   ↑ \(bytes(state.int("mesh_up")))    ↓ \(bytes(state.int("mesh_down")))")
                    .font(.caption)
            }.frame(maxWidth:.infinity,alignment:.leading).panel()
            Text("自动发现公网节点，无需配对。交换音源测速与成功率汇总，帮助在线播放和下载选源。仅收发经校验的公有领域和 CC0 录音。其他节点可见你的 IP 和文件标识。")
                .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal:false,vertical:true)
            #if os(iOS)
            Text("上传上限 512 KiB/s。仅限前台 Wi-Fi 或有线网络，低电量模式下暂停。")
                .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal:false,vertical:true)
            #else
            Text("公共上传上限 512 KiB/s。").font(.caption).foregroundStyle(.secondary)
            #endif
        }
    }
    private func remove(_ action:String,_ id:String) {
        removeAction = ["op":action,"id":id]
        confirmRemove = true
    }
    private var pairPanel:some View {
        VStack(alignment:.leading,spacing:10) {
            HStack {
                TextField("设备名称",text:$name).textFieldStyle(.roundedBorder)
                Button("保存"){run("rename",["id":name])}
            }
            HStack {
                let seconds = state.int("pairing")
                Text(seconds > 0 ? "可发现 · \(seconds) 秒" : "在两端同时打开配对")
                Spacer()
                Button(seconds > 0 ? "关闭配对" : "开始配对"){run("pairing",["on":seconds == 0])}
            }
            if let check = state["pending"] as? Object {
                Text("与 \(check.str("name")) 核对每一组验证码").font(.subheadline)
                Text(check.str("code")).font(.title2.monospaced().bold()).foregroundStyle(Color.accentColor)
                HStack {
                    if check.flag("approved") { Text("等待对方确认…") }
                    else { Button("一致，确认配对"){run("approve",["id":check.str("code"),"on":true])}.buttonStyle(.borderedProminent) }
                    Button("拒绝",role:.destructive){run("approve",["id":check.str("code"),"on":false])}
                }
            } else if state.int("pairing") > 0 {
                if !nearby.warning.isEmpty { Text(nearby.warning).font(.caption) }
                let hints = state.rows("nearby")
                ForEach(hints.indices,id:\.self) { i in
                    let hint = hints[i]
                    HStack {
                        VStack(alignment:.leading) { Text(hint.str("name"));Text(hint.str("addr")).font(.caption) }
                        Spacer()
                        Button("配对"){run("pair",["id":hint.str("addr")])}
                    }
                }
                HStack {
                    TextField("192.168.1.20:49156",text:$address).textFieldStyle(.roundedBorder).autocorrectionDisabled()
                    Button("手动配对"){run("pair",["id":address])}
                }
            }
        }.panel()
    }
    private func limitText(_ key:String,_ value:Int) -> String {
        if value == 0 {return "不限"}
        switch key {
        case "connections": return "\(value) 个"
        case "quota": return "\(value) GiB"
        default: return value >= 1024 ? "\(value / 1024) MiB/s" : "\(value) KiB/s"
        }
    }
    private func limit(_ title:String,_ key:String,_ values:[Int]) -> some View {
        Picker(title,selection:Binding(get:{state.int(key)},set:{v in
            run("limit",["id":key,"value":v])
        })) {
            ForEach(values,id:\.self) { value in Text(limitText(key,value)).tag(value) }
        }.pickerStyle(.menu).panel()
    }
    private var limits:some View {
        let speed = [0,64,128,256,512,1024,2048,4096,8192,16384,32768,65536]
        let stats = state["traffic"] as? Object ?? [:]
        return VStack(alignment:.leading,spacing:8) {
            Text("私人互联的带宽与存储 · \(state.int("active_count")) / \(state.int("connections")) 连接").font(.headline).padding(.top,8)
            VStack(alignment:.leading,spacing:6) {
                Text("↑ \(bytes(stats.int("up_rate")))/s    ↓ \(bytes(stats.int("down_rate")))/s").font(.headline).foregroundStyle(Color.accentColor)
                Text("本次运行  ↑ \(bytes(stats.int("session_up")))    ↓ \(bytes(stats.int("session_down")))").font(.caption)
                HStack {
                    Text("累计  ↑ \(bytes(stats.int("up")))    ↓ \(bytes(stats.int("down")))").font(.caption)
                    Spacer()
                    Button("清零"){remove("reset_stats","")}
                }
            }.panel()
            limit("上传总限速","up_limit",speed)
            limit("下载总限速","down_limit",speed)
            limit("并发连接上限","connections",Array(1...12))
            limit("共享空间上限","quota",[1,2,4,8,16,0])
            Text("已用与预留 \(bytes(state.int("used")))，包含未完成的下载。").font(.caption).foregroundStyle(.secondary)
        }
    }
    private func contact(_ d:Object) -> some View {
        let id = d.str("id")
        let paused = d.flag("paused")
        let status = paused ? "已暂停" : (d.flag("online") ? "在线" : "离线")
        return VStack(alignment:.leading,spacing:6) {
            HStack {
                VStack(alignment:.leading) {
                    Text(d.str("name") + " · " + status)
                    Text(d.str("addr")).font(.caption)
                    Text("↑ \(bytes(d.int("up")))   ↓ \(bytes(d.int("down")))").font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
                Button(paused ? "恢复" : "暂停"){run("pause_peer",["id":id,"on":!paused])}
                Button(managing == id ? "收起" : "管理"){
                    managing = managing == id ? "" : id
                    peerAddress = d.str("addr")
                }
            }
            if managing == id {
                Text("节点 \(String(id.prefix(12))) · ↑ \(bytes(d.int("up_rate")))/s  ↓ \(bytes(d.int("down_rate")))/s").font(.caption)
                TextField("设备地址",text:$peerAddress).textFieldStyle(.roundedBorder).autocorrectionDisabled()
                HStack {
                    Button("验证并重连"){run("reconnect",["id":id,"addr":peerAddress])}.disabled(paused || !state.flag("active"))
                    Spacer()
                    Button("取消配对",role:.destructive){remove("forget",id)}
                }
            }
        }.panel()
    }
    private var contacts:some View {
        let list = state.rows("peers")
        return VStack(alignment:.leading,spacing:8) {
            HStack {
                Text("已配对 · \(list.count)").font(.headline)
                Spacer()
                if state.flag("active") && !list.isEmpty {
                    Button(state.flag("refreshing") ? "正在刷新…" : "刷新曲库"){run("refresh")}.disabled(state.flag("refreshing"))
                }
            }
            ForEach(list.indices,id:\.self) { i in
                contact(list[i])
            }
        }.padding(.top,8)
    }
    private func add(_ file:URL) {
        adding = true
        Core.transfers.async {
            let scope = file.startAccessingSecurityScopedResource()
            defer {if scope {file.stopAccessingSecurityScopedResource()}}
            let r = Core.call("peer",["action":"share","authorized":true,"path":file.path,"title":file.deletingPathExtension().lastPathComponent])
            DispatchQueue.main.async {
                adding = false
                notice = r.str("error")
                run()
            }
        }
    }
    @ViewBuilder private var shares:some View {
        let items = state.rows("shared")
        if state.flag("enabled") && state.flag("upload") {
            HStack {
                Text("我的共享").font(.headline)
                Spacer()
                Button(adding ? "正在添加…" : "添加授权文件"){confirmShare = true}.disabled(adding)
            }.padding(.top,8)
            Text("MP3、FLAC、WAV、M4A，单个文件最大 160 MiB。").font(.caption).foregroundStyle(.secondary)
        } else if !items.isEmpty {Text("我的共享 · 已暂停").font(.headline)}
        ForEach(items.indices,id:\.self) { i in
            let song = items[i]
            HStack {
                VStack(alignment:.leading) { Text(song.str("title"));Text(bytes(song.int("size"))).font(.caption) }
                Spacer()
                Button("停止共享"){remove("unshare",song.str("id"))}
            }.panel()
        }
    }
    @ViewBuilder private var tracks:some View {
        let songs = state.rows("tracks")
        if !songs.isEmpty || (state.flag("enabled") && state.flag("download")) {
            Text("共享曲库 · \(songs.count)").font(.headline).padding(.top,8)
            if songs.isEmpty {Text("在另一台设备添加授权音乐，然后刷新曲库。").font(.caption).foregroundStyle(.secondary)}
        }
        if state.int("partials") > 0 && !(state["progress"] is Object) {
            HStack {
                Text("未完成 \(state.int("partials")) 个 · 预留 \(bytes(state.int("reserved")))")
                Spacer()
                Button("清理"){remove("clear_partial","")}
            }.panel()
        }
        if let progress = state["progress"] as? Object {
            Text("\(progress.int("workers")) 个节点 · \(progress.int("pieces")) / \(progress.int("blocks")) 块 · 已续传 \(bytes(progress.int("resumed")))").font(.caption)
            HStack {
                ProgressView(value:Double(progress.int("done")),total:Double(max(1,progress.int("total"))))
                Button("暂停"){run("cancel")}
            }.panel()
        }
        ForEach(songs.indices,id:\.self) { i in
            let song = songs[i]
            let id = song.str("id")
            HStack {
                VStack(alignment:.leading) {
                    Text(song.str("name")).lineLimit(2)
                    Text("\(song.str("ext").uppercased()) · \(bytes(song.int("size"))) · \(song.int("peers")) 个节点").font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
                Button("播放"){p.select("peer_play",key:"peer://"+id);dismiss()}.buttonStyle(.borderedProminent)
                if song.flag("saved") { Button("删除副本"){remove("delete",id)} }
                else if !(state["progress"] is Object) { Button(song.flag("partial") ? "续传" : "离线保存"){run("save",["id":id])} }
            }.panel()
        }
    }
    var body:some View {
        VStack {
            HStack {Text("设备互联").font(.title2.bold());Spacer();Button("完成"){dismiss()}}.padding()
            ScrollView {
                LazyVStack(alignment:.leading,spacing:8) {
                    publicMesh
                    toggle("私人设备互联","enabled")
                    if !notice.isEmpty {Text(notice).foregroundStyle(Color.accentColor)}
                    if state.flag("enabled") {
                        Text(state.flag("active") ? state.str("address") : state.str("blocked")).textSelection(.enabled)
                        if !state.str("status").isEmpty {Text(state.str("status")).font(.caption)}
                        pairPanel
                        toggle("允许可信 IPv4 跨网直连","wan")
                        toggle("接收与播放","download")
                        toggle("授权文件上传","upload")
                        toggle("仅 Wi-Fi 或有线网络","wifi")
                        toggle("低电量模式暂停","save_power")
                    } else {
                        Text("双方确认配对后，可分别开启上传和接收。公共节点无法获取你的本地文件、私人歌单或账号。").font(.caption).foregroundStyle(.secondary)
                    }
                    contacts
                    shares
                    tracks
                    limits
                }.padding()
            }
        }
        .onAppear {run();name = state.str("name");if state.flag("enabled") {notice = DeviceRuntime.shared.error}}
        .onDisappear {nearby.stop()}
        .onChange(of:phase) { current in if current == .active {run()} else {nearby.stop()} }
        .onReceive(pulse) { _ in if phase == .active && (state.flag("enabled") || state.flag("mesh_enabled")) {run()} }
        .confirmationDialog("所有已配对设备可以读取原始文件，包含内嵌标签和封面。",isPresented:$confirmShare,titleVisibility:.visible) {
            Button("我有权分享，选择文件"){picking = true}
        }
        .confirmationDialog(removeAction.str("op") == "reset_stats" ? "清零互联流量统计？" : "确认移除？原始文件会保留。",isPresented:$confirmRemove,titleVisibility:.visible) {
            Button("确认",role:.destructive){run(removeAction.str("op"),["id":removeAction.str("id")])}
        }
        .fileImporter(isPresented:$picking,allowedContentTypes:[.audio]) { result in
            switch result {
            case .success(let url): add(url)
            case .failure(let error): notice = error.localizedDescription
            }
        }
    }
}
