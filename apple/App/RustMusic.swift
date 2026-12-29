import SwiftUI
import Combine
#if os(macOS)
import AppKit
#else
import UIKit
#endif
import UniformTypeIdentifiers

@main
struct RustMusic: App {
    @StateObject private var p = Player()
    var body: some Scene {
        WindowGroup {
            Home(p:p)
                .preferredColorScheme(p.state.flag("dark") ? .dark : .light)
                .tint(Color(red:0.34,green:0.44,blue:0.79))
                #if os(macOS)
                .frame(minWidth:780,minHeight:570)
                #endif
        }
        #if os(macOS)
        .commands {
            CommandGroup(after:.appInfo) {
                Button(p.checking ? "正在检查更新…" : "检查更新…") {p.checkUpdate()}.disabled(p.checking)
            }
            CommandGroup(replacing:.newItem) {}
            CommandMenu("播放") {
                Button("播放或暂停") {p.toggle()}.keyboardShortcut("p",modifiers:[.command])
                Button("上一首") {p.select("prev")}.keyboardShortcut(.leftArrow,modifiers:[.command])
                Button("下一首") {p.select("next")}.keyboardShortcut(.rightArrow,modifiers:[.command])
            }
        }
        #endif
    }
}
extension View {
    func panel() -> some View {
        padding(13).frame(maxWidth:.infinity,alignment:.leading)
            .background(.regularMaterial,in:RoundedRectangle(cornerRadius:16,style:.continuous))
    }
}
private extension Dictionary where Key == String, Value == Any {
    var displayArtist: String {
        let artist = str("artist")
        guard str("platform") == "Open" else { return artist }
        return artist.isEmpty ? "公开" : "公开 · " + artist
    }
    var trackDuration: String {
        let seconds = int("duration_secs")
        return seconds > 0 ? String(format:"%02d:%02d",seconds / 60,seconds % 60) : "--:--"
    }
}
struct Home: View {
    @ObservedObject var p:Player
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.openURL) private var openURL
    @State private var page = 0
    @State private var picker = false
    @State private var folder = false
    @State private var showPlayer = false
    @State private var share = ""
    @State private var importer = false
    let tabs = ["音乐库","歌曲","队列","设置"]
    let icons = ["square.stack","music.note","list.bullet","gearshape"]
    var body: some View {
        VStack(spacing:0) {
            HStack(spacing:0) {
                #if os(macOS)
                VStack(alignment:.leading,spacing:12) {
                    Label("Rust Music",systemImage:"waveform").font(.title2.bold()).padding(.bottom,15)
                    ForEach(0..<4,id:\.self) { i in
                        Button { choose(i) } label: {
                            Label(tabs[i],systemImage:icons[i]).padding(10).frame(maxWidth:.infinity,alignment:.leading)
                                .background(Color.accentColor.opacity(page == i ? 0.16 : 0),in:RoundedRectangle(cornerRadius:12))
                        }.buttonStyle(.plain)
                    }
                    Spacer()
                }.padding(18).frame(width:195).background(.thinMaterial)
                #endif
                VStack(spacing:10) {
                    HStack {
                        Text(page == 1 ? p.name : tabs[page]).font(.title2.bold()).lineLimit(1)
                        Spacer()
                        if p.searching || p.loading { ProgressView().controlSize(.small) }
                        if page == 0 { Button { folder = false;picker = true } label:{Label("导入",systemImage:"plus")} }
                    }
                    if page == 0 || page == 1 { searchBox }
                    if !p.updateBanner.isEmpty {
                        HStack {
                            Label(p.updateBanner,systemImage:"arrow.down.circle").font(.subheadline)
                            Spacer()
                            Button("查看更新") { p.updateBanner = ""; p.showUpdate = true }
                            Button("稍后") { p.updateBanner = "" }
                        }.panel()
                    }
                    if !p.message.isEmpty {
                        HStack { Text(p.message).font(.caption).lineLimit(3);Spacer()
                            Button {p.message = ""} label:{Image(systemName:"xmark")}
                        }.panel()
                    }
                    ScrollView {
                        LazyVStack(alignment:.leading,spacing:8) {
                            if page == 0 {library}
                            else if page == 3 {SettingsPanel(p:p,folder:{folder = true;picker = true})}
                            else {tracks}
                        }
                    }
                }.padding(16)
            }
            if !p.current.isEmpty {
                HStack(spacing:16) {
                    Button {showPlayer = true} label:{
                        HStack {
                            Image(systemName:"waveform").font(.title2).foregroundColor(.accentColor)
                            VStack(alignment:.leading) {
                                Text(p.current.str("title")).font(.headline).lineLimit(1)
                                Text(p.current.displayArtist).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                            }
                            Spacer()
                        }.contentShape(Rectangle())
                    }
                    Transport(p:p)
                }.buttonStyle(.plain).panel().padding(.horizontal,12).padding(.bottom,8)
            }
            #if os(iOS)
            HStack {
                ForEach(0..<4,id:\.self) { i in
                    Button {choose(i)} label:{
                        VStack(spacing:4){Image(systemName:icons[i]);Text(tabs[i]).font(.caption)}
                            .frame(maxWidth:.infinity).foregroundColor(page == i ? .accentColor : .secondary)
                    }
                }
            }.padding(.vertical,9).background(.regularMaterial)
            #endif
        }
        .background(LinearGradient(colors:[Color.indigo.opacity(0.15),Color.gray.opacity(0.09),Color.blue.opacity(0.13)],startPoint:.topLeading,endPoint:.bottomTrailing).ignoresSafeArea())
        .onAppear { p.checkIfDue();DeviceRuntime.shared.setForeground(scenePhase == .active) }
        .onChange(of:scenePhase) { phase in
            DeviceRuntime.shared.setForeground(phase == .active)
            if phase == .active { p.checkIfDue() }
        }
        .onChange(of:p.searching){ active in if !active {page = 1} }
        .sheet(isPresented:$showSources){sourcePicker}
        .sheet(isPresented:$showPlayer){NowPlaying(p:p)}
        .alert("检查更新",isPresented:$p.showUpdate) {
            if let url = p.projectURL {
                #if os(macOS)
                Button("下载新版工程"){openURL(url)}
                #else
                Button("查看安装说明"){
                    if let guide = URL(string:"https://github.com/Mr-Yao1/rust-music/blob/main/apple/README.md"){openURL(guide)}
                }
                Button("下载新版工程"){openURL(url)}
                #endif
            }
            Button("关闭",role:.cancel){}
        } message: { Text(p.updateNotice) }
        .alert("导入在线歌单",isPresented:$importer) {
            TextField("歌单链接或 ID",text:$share)
            Button("取消",role:.cancel){}
            Button("导入"){p.search(importing:share)}.disabled(p.searching)
        }
        .fileImporter(isPresented:$picker,allowedContentTypes:folder ? [.folder] : [.audio],allowsMultipleSelection:!folder) { result in
            do {
                let urls = try result.get()
                if folder,let first = urls.first {
                    try Core.setFolder(first);p.directory = first.lastPathComponent
                } else if !urls.isEmpty { p.add(urls);page = 1 }
            } catch {p.message = error.localizedDescription}
        }
    }
    private var searchBox: some View {
        VStack(alignment:.leading,spacing:10) {
            HStack {
                Image(systemName:"magnifyingglass").foregroundStyle(.secondary)
                TextField("歌曲或歌手",text:$p.query).textFieldStyle(.plain).onSubmit {p.search()}
                Button("搜索") {p.search()}
            }
            Picker("搜索范围",selection:$p.searchScope) {
                Text("综合搜索").tag(0)
                Text("开放曲库").tag(4)
            }.labelsHidden().pickerStyle(.segmented)
                .onChange(of:p.searchScope) { _ in p.search() }
            Text(p.searchScope == 4
                ? "独立音乐、历史录音与 Keynata Commons 的 CC0 生成器乐。试搜「钢琴」或 Waiting。"
                : "搜索 5 个目录，播放取决于授权和可用音源。")
                .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal:false,vertical:true)
        }.disabled(p.searching).panel()
    }
    func choose(_ i:Int) {
        if i == 2 {p.show("queue","播放队列")}
        if i == 1 && p.list == "queue" {p.show("local","本地音乐")}
        page = i
    }
    func entry(_ k:String,_ name:String,_ icon:String,_ count:Int) -> some View {
        Button {
            p.show(k,name);page = 1
        } label:{
            HStack {Label(name,systemImage:icon).lineLimit(1);Spacer();Text("\(count)").foregroundStyle(.secondary);Image(systemName:"chevron.right").font(.caption)}
                .panel().contentShape(Rectangle())
        }.buttonStyle(.plain)
    }
    var library: some View {
        Group {
            entry("local","本地音乐","music.note",p.state.int("local"))
            entry("history","最近播放","clock",p.state.int("history"))
            Text("我的收藏").font(.headline).padding(.top)
            entry("favorites","收藏单曲","heart",p.state.int("favorites"))
            Text("收藏歌单").font(.subheadline).foregroundStyle(.secondary)
            groups("saved","saved:")
            HStack {Text("我的歌单").font(.headline);Spacer();Button("导入在线歌单"){importer = true}}.padding(.top)
            groups("playlists","pl:")
        }
    }
    func groups(_ group:String,_ prefix:String) -> some View {
        let a = p.state.rows(group)
        return ForEach(a.indices,id:\.self) { i in
            let item = a[i]
            entry(prefix+item.str("id"),item.str("name"),"music.note.list",item.int("count"))
        }
    }
    @ViewBuilder var tracks: some View {
        if p.list.hasPrefix("pl:") {
            Button("收藏整个歌单") {
                p.change("collect",0,String(p.list.dropFirst(3)));p.message = "已保存到收藏歌单"
            }.buttonStyle(.bordered)
        }
        if p.songs.isEmpty && !p.searching {
            Text(p.list == "search" ? "试试其他关键词" : "这里还没有歌曲").foregroundStyle(.secondary).padding()
        }
        ForEach(p.songs.indices,id:\.self) { i in
            let s = p.songs[i]
            HStack {
                Button {p.select("play",i)} label:{
                    HStack {
                        Text("\(i+1)").font(.caption.monospacedDigit()).foregroundStyle(.secondary).frame(width:30)
                        VStack(alignment:.leading) {
                            Text(s.str("title")).font(.headline).lineLimit(1)
                            Text(s.displayArtist).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                        Spacer(minLength:0)
                        Text(s.trackDuration).font(.caption.monospacedDigit()).foregroundStyle(.secondary).fixedSize()
                    }.contentShape(Rectangle())
                }.buttonStyle(.plain)
                Menu {options(s,i)} label:{ Image(systemName:"ellipsis.circle").font(.title3) }.fixedSize()
            }.panel().contextMenu {options(s,i)}
        }
    }
    @State private var showSources = false
    @State private var selectedIndex = 0
    @State private var selectedSong:Object = [:]
    @State private var choices:[Object] = []
    private var sourcePicker: some View {
        VStack(spacing:12) {
            HStack {
                Text("切换音源并播放").font(.headline)
                Spacer()
                Button("取消",role:.cancel){showSources = false}
            }
            ScrollView {
                VStack(spacing:6) {
                    sourceOption("自动选择",nil,!choices.contains { $0.flag("selected") })
                    ForEach(choices.indices,id:\.self) { i in
                        let row = choices[i]
                        let label = row.str("name") + (row.flag("last") ? " · 上次成功" : "")
                        sourceOption(label,row.int("id"),row.flag("selected"))
                    }
                }
            }
        }.padding(16)
        #if os(macOS)
        .frame(width:360,height:420)
        #endif
    }
    private func sourceOption(_ label:String,_ id:Int?,_ checked:Bool) -> some View {
        Button { playSource(id) } label: {
            HStack {
                Text(label)
                Spacer()
                if checked { Image(systemName:"checkmark").foregroundColor(.accentColor) }
            }.panel().contentShape(Rectangle())
        }.buttonStyle(.plain)
    }
    private func playSource(_ id:Int?) {
        showSources = false
        guard p.songs.indices.contains(selectedIndex), p.songs[selectedIndex].str("id") == selectedSong.str("id"),
            p.songs[selectedIndex].str("platform") == selectedSong.str("platform") else { p.message = "列表已更新，请重新选择"; return }
        let reply = Core.call("sources",["song":selectedSong,"i":id ?? 0,"action":id == nil ? "auto" : "choose"])
        if reply.str("error").isEmpty { p.select("play",selectedIndex) }
        else { p.message = reply.str("error") }
    }
    private func openOriginal(_ song:Object) {
        let reply = Core.call("official_url",song)
        let error = reply.str("error")
        guard error.isEmpty else { p.message = error; return }
        guard let url = URL(string:reply.str("url")), url.scheme == "https",
              url.host?.isEmpty == false, url.user == nil else {
            p.message = "这首歌没有可用的原平台链接"
            return
        }
        openURL(url) { accepted in
            if !accepted { p.message = "无法打开原平台，请检查默认浏览器" }
        }
    }
    @ViewBuilder func options(_ song:Object,_ idx:Int) -> some View {
        Button("播放"){p.select("play",idx)}
        if song.str("platform") != "Local" && song.str("platform") != "Open" {
            Button("切换音源") {
                selectedIndex = idx
                selectedSong = song
                choices = Core.call("sources",["song":song]).rows("rows").filter { $0.flag("enabled") && $0.flag("connected") }
                showSources = true
            }
            Button("在原平台打开"){openOriginal(song)}
        }
        Button(p.downloadLabel){p.download(song)}
        if p.list == "local" {Button("从本地列表移除",role:.destructive){p.change("remove",idx,"local")}}
    }
}
struct Transport:View {
    @ObservedObject var p:Player
    var body:some View {
        HStack(spacing:16){
            Button {p.select("prev")} label:{Image(systemName:"backward.end.fill")}
            Button {p.toggle()} label:{Image(systemName:p.playing ? "pause.circle.fill" : "play.circle.fill").font(.largeTitle).foregroundColor(.accentColor)}
            Button {p.select("next")} label:{Image(systemName:"forward.end.fill")}
        }.buttonStyle(.plain)
    }
}
struct NowPlaying: View {
    @ObservedObject var p: Player
    @Environment(\.dismiss) private var dismiss
    @State private var drag: Double?
    var body: some View {
        VStack(spacing:15) {
            HStack {
                Button("完成"){dismiss()};Spacer()
                Button {p.change("heart")} label:{Image(systemName:p.state.flag("fav") ? "heart.fill" : "heart")}
            }
            Text(p.current.str("title")).font(.title.bold()).lineLimit(1)
            Text(p.current.displayArtist).foregroundStyle(.secondary)
            if p.lines.isEmpty {
                Spacer();Image(systemName:"waveform").font(.system(size:70)).foregroundColor(.accentColor);Spacer()
            } else { lyrics }
            Slider(value:Binding(get:{drag ?? p.progress},set:{drag = $0}),in:0...max(1,p.length),onEditingChanged:{editing in
                if !editing,let value = drag { p.schedule(value,play:p.playing);drag = nil }
            })
            Transport(p:p)
            Button(["列表循环","单曲循环","随机播放"][p.state.int("mode")]) {p.change("mode")}
            Button(p.downloadLabel){p.download(p.current)}
            if !p.message.isEmpty {Text(p.message).font(.caption)}
        }.padding(24)
        #if os(macOS)
        .frame(width:430,height:550)
        #endif
    }
    var lyrics:some View {
        let active = p.lines.lastIndex { $0.int("ms") <= Int(p.progress*1000) } ?? 0
        return ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing:16) {
                    ForEach(p.lines.indices,id:\.self){i in
                        let line = p.lines[i]
                        Button {p.schedule(Double(line.int("ms"))/1000,play:p.playing)} label:{
                            VStack {
                                Text(line.str("text"))
                                if p.state.flag("translate") && !line.str("sub").isEmpty {Text(line.str("sub")).font(.caption)}
                            }.foregroundColor(i == active ? .accentColor : .secondary)
                        }.buttonStyle(.plain).id(i)
                    }
                }
            }.onChange(of:active){i in withAnimation {proxy.scrollTo(i,anchor:.center)} }
        }
    }
}
struct SettingsPanel:View {
    @ObservedObject var p:Player
    let folder:()->Void
    func choice(_ title:String,_ key:String,_ opts:[String]) -> some View {
        Picker(title,selection:Binding(get:{p.state.int(key)},set:{p.change(key,$0)})) {
            ForEach(opts.indices,id:\.self){ i in Text(opts[i]).tag(i) }
        }.pickerStyle(.menu).panel()
    }
    func toggle(_ label:String,_ key:String) -> some View {
        Toggle(label,isOn:Binding(get:{p.state.flag(key)},set:{_ in p.change(key)})).toggleStyle(.switch).panel()
    }
    var body:some View {
        Group {
            toggle("深色主题","dark")
            toggle("歌词翻译","translate")
            choice("播放音质","quality",["标准 128k","极高 320k","无损 FLAC"])
            choice("均衡器","preset",["关闭","低音增强","人声","摇滚","流行","古典","电子"])
            Text("歌曲下载").font(.headline).padding(.top)
            choice("下载格式","download_format",["MP3","FLAC 原文件"])
            if p.rate > 0 {choice("下载音质","download_quality",Core.rates.map { "\($0) kbps" })}
            HStack {Text("下载目录");Spacer();Text(p.directory).lineLimit(1).foregroundStyle(.secondary);Button("更改",action:folder)}.panel()
            Button("恢复默认目录"){UserDefaults.standard.removeObject(forKey:"downloadBookmark");p.directory = Core.standardFolder.lastPathComponent}
        }
        Section {
            Text("音源管理").font(.headline).padding(.top)
            DeviceSettings(p:p)
            SourcePanel()
            SourceLog()
            Text("曲库连接（可选）").font(.headline)
            Text("个人曲库访问密钥保存在钥匙串。").font(.caption).foregroundStyle(.secondary)
            ForEach(LibraryVault.names.indices,id:\.self) { i in LibraryRow(index:i) }
        }
        Text("关于 Rust Music").font(.headline).padding(.top)
        HStack {
            VStack(alignment:.leading,spacing:4) {
                Text(p.versionText).font(.subheadline)
                Text(p.checking ? "正在连接 GitHub…" : "检查 Apple 工程更新").font(.caption).foregroundStyle(.secondary)
            }
            Spacer()
            Button("检查更新"){p.checkUpdate()}.disabled(p.checking).buttonStyle(.borderedProminent)
        }.panel()
        VStack(alignment:.leading,spacing:10) {
            Toggle("自动检查更新",isOn:$p.automaticUpdates)
            Toggle("系统更新通知",isOn:Binding(get:{p.systemAlerts},set:{p.setSystemAlerts($0)}))
                .disabled(!p.automaticUpdates)
            Text("启动或回到前台时检查，每天一次。发现新版后会在应用内提醒，可选系统通知。").font(.caption).foregroundStyle(.secondary)
        }.toggleStyle(.switch).panel()
        Text("本地缓存").font(.headline).padding(.top)
        choice("最大缓存","limit",["不限"] + (1...100).map { "\($0) GB" })
        Button("清理播放缓存"){_ = Core.call("clear");p.message = "缓存已清理"}.buttonStyle(.bordered)
    }
}

struct LibraryRow:View {
    let index:Int
    @State private var url = ""
    @State private var token = ""
    @State private var busy = false
    @State private var connected = false
    @State private var notice = ""
    private func refresh() {
        url = Core.call("library_address",["i":index]).str("url")
        connected = !url.isEmpty
    }
    private func save(_ remove: Bool) {
        let server = remove ? "" : url.trimmingCharacters(in:.whitespacesAndNewlines)
        let secret = remove ? "" : token.trimmingCharacters(in:.whitespacesAndNewlines)
        guard remove || (!server.isEmpty && (index == 2 || !secret.isEmpty)) else {notice = "请输入地址和密钥";return}
        busy = true
        token = ""
        notice = ""
        DispatchQueue.global(qos:.userInitiated).async {
            let result = LibraryVault.save(index,server,secret)
            DispatchQueue.main.async {
                busy = false
                notice = result
                if result.isEmpty {refresh()}
            }
        }
    }
    var body: some View {
        VStack(alignment:.leading,spacing:8) {
            HStack {
                Text(LibraryVault.names[index]).bold()
                Spacer()
                Text(connected ? "已连接" : "未连接").font(.caption).foregroundStyle(.secondary)
            }
            if index == 2 { Text("填写授权曲库 JSON 地址，公开目录可以留空令牌。").font(.caption).foregroundStyle(.secondary) }
            TextField(index == 2 ? "https://music.example.com/catalog.json" : "https://music.example.com",text:$url)
                .autocorrectionDisabled().textFieldStyle(.roundedBorder)
            SecureField(index == 2 ? "Bearer 令牌（可选）" : (index == 0 ? "OpenSubsonic API Key" : "Jellyfin Access Token"),text:$token)
                .textFieldStyle(.roundedBorder)
            HStack {
                Button("测试并保存"){save(false)}.buttonStyle(.borderedProminent)
                if connected { Button("断开"){save(true)}.buttonStyle(.bordered) }
                if busy {ProgressView().controlSize(.small)}
            }
            if !notice.isEmpty {Text(notice).font(.caption).foregroundStyle(.secondary)}
        }.disabled(busy).panel().onAppear {refresh()}
    }
}

struct SourcePanel:View {
    @State private var warm = true
    @State private var stream = true
    @State private var smart = true
    @State private var community = false
    @State private var buffer = false
    @State private var rows:[Object] = []
    @State private var testing = Set<Int>()
    @State private var notice = ""
    private func reload() {
        let state = Core.call("sources")
        rows = state.rows("rows")
        warm = state.flag("warm")
        stream = state.flag("stream")
        buffer = state.flag("buffer")
        smart = state.flag("smart")
        community = state.flag("community")
    }
    private func edit(_ action:String,_ id:Int = 0) {
        let result = Core.call("sources",["action":action,"i":id])
        notice = result.str("error")
        if notice.isEmpty {
            rows = result.rows("rows")
            warm = result.flag("warm")
            stream = result.flag("stream")
            buffer = result.flag("buffer")
            smart = result.flag("smart")
            community = result.flag("community")
            if action == "forget" { notice = "已清除成功记录，保留手动选择" }
        }
    }
    private func probe(_ id:Int) {
        testing.insert(id)
        notice = ""
        DispatchQueue.global(qos:.utility).async {
            let result = Core.call("sources",["action":"test","i":id])
            DispatchQueue.main.async {
                testing.remove(id)
                notice = result.str("error")
                reload()
            }
        }
    }
    private func source(_ r:Object,_ pos:Int) -> some View {
        let id = r.int("id")
        let enabled = r.flag("enabled")
        return VStack(alignment:.leading,spacing:8) {
            Toggle(isOn:Binding(get:{enabled},set:{ on in edit(on ? "enable" : "disable",id) })) {
                Text("\(pos + 1)   \(r.str("name"))").font(.headline)
            }.toggleStyle(.switch)
            HStack {
                Text(testing.contains(id) ? "测试中…" : r.str("status")).font(.caption).foregroundStyle(.secondary)
                Spacer()
                Button("测试"){probe(id)}.disabled(!enabled || !r.flag("connected") || testing.contains(id))
                Button {edit("up",id)} label:{Image(systemName:"arrow.up")}.disabled(pos == 0).accessibilityLabel("上移")
                Button {edit("down",id)} label:{Image(systemName:"arrow.down")}.disabled(pos + 1 == rows.count).accessibilityLabel("下移")
            }.buttonStyle(.bordered)
        }.panel()
    }
    var body:some View {
        VStack(alignment:.leading,spacing:8) {
            Toggle("流式播放",isOn:Binding(get:{stream},set:{edit($0 ? "stream_on" : "stream_off")}))
            Text("先校验开头和时长，完整校验后写入缓存。").font(.caption).foregroundStyle(.secondary)
            Toggle("智能音源排序",isOn:Binding(get:{smart},set:{edit($0 ? "smart_on" : "smart_off")}))
            Text("参考近期响应速度与成功率，保留单曲首选。").font(.caption).foregroundStyle(.secondary)
            Toggle("社区音源统计",isOn:Binding(get:{community},set:{edit($0 ? "community_on" : "community_off")}))
            Text("与已配对设备交换测速汇总。公共 P2P 加速在「设备互联」中单独设置。").font(.caption).foregroundStyle(.secondary)
            Toggle("预热下一首",isOn:Binding(get:{warm},set:{edit($0 ? "warm_on" : "warm_off")}))
            Text("当前歌曲剩余 30 秒时，预解析下一首的播放地址。").font(.caption).foregroundStyle(.secondary)
            Toggle("提前缓冲下一首",isOn:Binding(get:{buffer},set:{edit($0 ? "buffer_on" : "buffer_off")}))
            Text("开启时同时启用预热。曲末预取开头 256 KiB，会额外消耗流量。").font(.caption).foregroundStyle(.secondary)
            Text("优先尝试单曲指定和上次成功的音源，速度接近时沿用列表顺序。公开目录按歌名或歌手查找公有领域及 CC0 录音。").font(.caption).foregroundStyle(.secondary)
            ForEach(rows.indices,id:\.self) { i in source(rows[i],i) }
            HStack {
                Button("恢复默认顺序"){edit("reset")}
                Button("清除成功记录"){edit("forget")}
            }.buttonStyle(.bordered)
            if !notice.isEmpty {Text(notice).font(.caption)}
        }.onAppear {reload()}.onReceive(Timer.publish(every:1,on:.main,in:.common).autoconnect()) { _ in reload() }
    }
}

struct SourceLog: View {
    @State private var log = ""
    @State private var expanded = false
    private func read(_ action:String = "log") { log = Core.call("sources",["action":action]).str("log") }
    var body:some View {
        DisclosureGroup("音源诊断 · 本次运行（UTC）",isExpanded:$expanded) {
            VStack(alignment:.leading,spacing:8) {
                HStack {
                    Button("刷新"){ read() }
                    Button("复制") {
                        #if os(macOS)
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(log,forType:.string)
                        #else
                        UIPasteboard.general.string = log
                        #endif
                    }.disabled(log.isEmpty)
                    Button("清空"){ read("clear_log") }.disabled(log.isEmpty)
                }.buttonStyle(.bordered)
                Text(log.isEmpty ? "暂无记录，请先测试音源或播放歌曲。" : log).font(.caption).textSelection(.enabled)
            }.padding(.top,6)
        }.onChange(of:expanded){ show in if show {read()} }.panel()
    }
}
