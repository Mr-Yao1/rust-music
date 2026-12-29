import SwiftUI
import AVFoundation
import MediaPlayer
import UserNotifications


// The Rust reader blocks only on a dedicated worker, never on an audio render callback.
// At most three small buffers are in flight. The main queue owns all player state.
private final class PCMFeed {
    let id: Int
    let worker = DispatchQueue(label:"music.decode.stream",qos:.userInitiated)
    private var handle: UnsafeMutableRawPointer?
    private var rate: UInt32 = 0
    private var channels: UInt32 = 0
    var submitted: AVAudioFramePosition = 0
    var format: AVAudioFormat?
    init(_ id:Int) { self.id = id }
    deinit { if let p = handle { rm_pcm_close(p) } }
    func read() -> AVAudioPCMBuffer? {
        if handle == nil { handle = rm_pcm_open(UInt64(id), &rate, &channels) }
        guard let reader = handle, channels > 0,
              let fmt = AVAudioFormat(standardFormatWithSampleRate:Double(rate),channels:channels) else { return nil }
        let count = min(32768,max(2048,Int(rate)/4))
        var samples = [Float](repeating:0,count:count * Int(channels))
        let frames = samples.withUnsafeMutableBufferPointer { rm_pcm_read(reader,$0.baseAddress,UInt32(count)) }
        guard frames > 0,let b = AVAudioPCMBuffer(pcmFormat:fmt,frameCapacity:AVAudioFrameCount(frames)),
              let planes = b.floatChannelData else {return nil}
        b.frameLength = AVAudioFrameCount(frames)
        for c in 0..<Int(channels) {
            for i in 0..<Int(frames) { planes[c][i] = samples[i*Int(channels)+c] }
        }
        return b
    }
}

final class Player: NSObject, ObservableObject {
    @Published var checking = false
    @Published var updateNotice = ""
    @Published var showUpdate = false
    @Published var projectURL: URL?
    var versionText: String {
        let info = Bundle.main.infoDictionary
        let version = info?["CFBundleShortVersionString"] as? String ?? "—"
        let build = info?["CFBundleVersion"] as? String ?? "—"
        return "版本 \(version) · 构建 \(build)"
    }
    @Published var automaticUpdates = UserDefaults.standard.object(forKey:"automaticUpdates") as? Bool ?? true {
        didSet {
            UserDefaults.standard.set(automaticUpdates,forKey:"automaticUpdates")
            if automaticUpdates {
                checkIfDue()
            } else {
                updateBanner = ""
                removeNotifications()
            }
        }
    }
    @Published private(set) var systemAlerts = UserDefaults.standard.bool(forKey:"updateSystemAlerts")
    @Published var updateBanner = ""
    private var updateTimer: Timer?
    private let notificationID = "rustmusic.new-version"
    private var openAfterCheck = false
    private func removeNotifications() {
        let center = UNUserNotificationCenter.current()
        center.removePendingNotificationRequests(withIdentifiers:[notificationID])
        center.removeDeliveredNotifications(withIdentifiers:[notificationID])
    }
    func setSystemAlerts(_ enabled: Bool) {
        guard enabled else {
            systemAlerts = false
            UserDefaults.standard.set(false,forKey:"updateSystemAlerts")
            removeNotifications()
            return
        }
        UNUserNotificationCenter.current().requestAuthorization(options:[.alert]) { granted, _ in
            DispatchQueue.main.async {
                self.systemAlerts = granted
                UserDefaults.standard.set(granted,forKey:"updateSystemAlerts")
                if !granted { self.message = "系统通知未开启。请在系统设置中允许 Rust Music 发送通知，应用内提醒仍可使用。" }
            }
        }
    }
    private func notifyRelease(_ reply: Object) {
        let number = reply.int("build")
        let prefs = UserDefaults.standard
        guard number > 0, number > prefs.integer(forKey:"lastAlertedBuild") else { return }
        updateBanner = reply.str("message")
        prefs.set(number,forKey:"lastAlertedBuild")
        guard systemAlerts else { return }
        let content = UNMutableNotificationContent()
        content.title = "Rust Music · 发现新版本"
        content.body = "版本 \(reply.str("version")) 已发布。点按查看更新和安装说明。"
        let request = UNNotificationRequest(identifier:notificationID,content:content,trigger:nil)
        UNUserNotificationCenter.current().add(request) { error in
            if error != nil { self.report("系统通知发送失败，请查看应用内更新提示。") }
        }
    }
    func checkIfDue() {
        let remaining = UserDefaults.standard.double(forKey:"nextReleaseCheck") - Date().timeIntervalSince1970
        guard automaticUpdates, !checking, !showUpdate, remaining <= 0 || remaining > 86400 else { return }
        checkUpdate(automatic:true)
    }
    func checkUpdate(automatic:Bool = false) {
        guard !checking else {
            if !automatic { openAfterCheck = true }
            return
        }
        checking = true
        let build = Int(Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "") ?? 0
        DispatchQueue.global(qos:.utility).async {
            let reply = Core.call("check_update",["key":"apple","i":build])
            DispatchQueue.main.async {
                self.checking = false
                let quiet = automatic && !self.openAfterCheck
                self.openAfterCheck = false
                if quiet && !self.automaticUpdates { return }
                let error = reply.str("error")
                let delay: TimeInterval = error.isEmpty ? 86400 : 3600
                UserDefaults.standard.set(Date().timeIntervalSince1970 + delay,forKey:"nextReleaseCheck")
                if quiet && !error.isEmpty { return }
                self.updateNotice = error.isEmpty ? reply.str("message") : error
                self.projectURL = nil
                if reply.flag("available"), let url = URL(string:reply.str("url")) {
                    self.projectURL = url
                    #if os(macOS)
                    self.updateNotice += "\n下载新版 Xcode 工程后，请在 Mac 上重新构建应用。"
                    #else
                    self.updateNotice += "\n新版需在 Mac 上用 Xcode 构建和签名后安装到 iPhone。"
                    #endif
                    if quiet { self.notifyRelease(reply) }
                } else if error.isEmpty {
                    self.updateBanner = ""
                    self.removeNotifications()
                }
                if !quiet {
                    self.updateBanner = ""
                    self.showUpdate = true
                }
            }
        }
    }
    @Published var state = Core.start()
    @Published var list = "local"
    @Published var name = "本地音乐"
    @Published var songs = [Object]()
    @Published var progress = 0.0
    @Published var length = 0.0
    @Published var playing = false
    @Published var loading = false
    @Published var message = ""
    @Published var lines = [Object]()
    @Published var searching = false
    @Published var query = ""
    @Published var searchScope = 0
    @Published var directory = (try? Core.selectedFolder().lastPathComponent) ?? "请重新选择"
    var current: Object { state["current"] as? Object ?? [:] }
    var rate: Int { state.int("download_format") == 1 ? 0 : Core.rates[state.int("download_quality")] }
    var downloadLabel: String { rate == 0 ? "下载 FLAC" : "下载 MP3 · \(rate) kbps" }
    private let engine = AVAudioEngine()
    private let node = AVAudioPlayerNode()
    private let eq = AVAudioUnitEQ(numberOfBands:5)
    private var file: AVAudioFile?
    private var stamp = 0
    private var segment = 0
    private var offset = 0.0
    private var ticker: Timer?
    private var resumeOnEnd = false
    override init() {
        super.init()
        UNUserNotificationCenter.current().delegate = self
        updateTimer = Timer.scheduledTimer(withTimeInterval:300,repeats:true) { [weak self] _ in self?.checkIfDue() }
        engine.attach(node)
        engine.attach(eq)
        engine.connect(eq,to:engine.mainMixerNode,format:nil)
        show("local","本地音乐")
        remote()
        ticker = Timer.scheduledTimer(withTimeInterval:0.4,repeats:true) { [weak self] _ in self?.tick() }
        #if os(iOS)
        let center = NotificationCenter.default
        center.addObserver(forName:AVAudioSession.interruptionNotification,object:nil,queue:.main) { [weak self] n in
            guard let p = self, let info = n.userInfo,let kind = info[AVAudioSessionInterruptionTypeKey] as? UInt else { return }
            if kind == AVAudioSession.InterruptionType.began.rawValue { p.resumeOnEnd = p.playing; p.pause() }
            else if p.resumeOnEnd && ((info[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0) & 1 != 0) { p.resume() }
        }
        center.addObserver(forName:AVAudioSession.routeChangeNotification,object:nil,queue:.main) { [weak self] n in
            if n.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt == AVAudioSession.RouteChangeReason.oldDeviceUnavailable.rawValue { self?.pause() }
        }
        #endif
    }
    func show(_ k:String,_ title:String) {
        list = k; name = title
        songs = Core.call("list",["key":k]).rows("songs")
    }
    func change(_ op:String,_ i:Int = 0,_ key:String = "") {
        let result = Core.call(op,["i":i,"key":key])
        if !result.str("error").isEmpty { message = result.str("error"); return }
        state = result
        if op == "heart" || op == "remove" { show(list,name) }
        if op == "preset" { updateEQ() }
    }
    func search(importing playlist:String? = nil) {
        let text = (playlist ?? query).trimmingCharacters(in:.whitespacesAndNewlines)
        let importing = playlist != nil
        let filter = importing ? 0 : searchScope
        let title = filter == 4 ? "开放曲库" : "搜索结果"
        guard !searching else { return }
        if !importing && list == "search" {
            songs = []
            name = title
        }
        guard !text.isEmpty else { return }
        searching = true
        DispatchQueue.global(qos:.userInitiated).async {
            let r = Core.call(importing ? "import" : "search",["key":text,"i":filter])
            DispatchQueue.main.async {
                self.searching = false
                if !r.str("error").isEmpty { self.message = r.str("error"); return }
                self.state = Core.call("state")
                if importing {
                    let title = self.state.rows("playlists").first?.str("name") ?? "我的歌单"
                    self.show("pl:"+r.str("id"),title)
                } else { self.show("search",title) }
            }
        }
    }
    func add(_ urls:[URL]) {
        DispatchQueue.global(qos:.userInitiated).async {
            do {
                try Core.add(urls)
                DispatchQueue.main.async { self.state = Core.call("state"); self.show("local","本地音乐") }
            } catch { self.report(error.localizedDescription) }
        }
    }
    func report(_ s:String) { DispatchQueue.main.async { self.message = s } }
    func download(_ song:Object) {
        do {
            let folder = try Core.selectedFolder()
            let quality = rate
            message = "正在保存 · " + song.str("title")
            Core.transfers.async {
                do { let n = try Core.download(song,rate:quality,directory:folder); self.report("已保存 · "+n) }
                catch { self.report(error.localizedDescription) }
            }
        } catch { message = "请在设置中重新选择下载目录" }
    }
    func updateEQ() {
        let curves:[[Float]] = [[0,0,0,0,0],[5,3,0,0,-1],[-2,-1,3,4,1],[4,2,-2,2,4],[-1,2,3,1,2],[2,0,0,2,3],[5,2,-1,1,5]]
        let preset = state.int("preset")
        for (i,b) in eq.bands.enumerated() {
            b.filterType = .parametric
            b.frequency = Float([80,250,1000,4000,12000][i])
            b.bandwidth = 1.2
            b.gain = curves[preset][i]; b.bypass = preset == 0
        }
        eq.globalGain = -(curves[preset].max() ?? 0)
    }
    private var feed: PCMFeed?
    private var pendingRequest: Int?
    private var desiredPlay = true
    private var started = false
    private var seekWhenReady: Double?
    private func recordStart() {
        guard playing,!started else {return}
        started = true
        change("started")
        if list == "history" { show("history","最近播放") }
    }
    private func watch(_ token:Int) {
        guard stamp == token,let request = pendingRequest else {return}
        let id = Core.call("stream",["request":request]).int("id")
        if id != (feed?.id ?? 0) {
            if feed != nil {node.stop(); engine.stop(); playing = false;loading = true;feed = nil;progress = 0;publish()}
            if id > 0 && seekWhenReady == nil {
                let source = PCMFeed(id)
                feed = source
                for _ in 0..<3 {requestBuffer(source)}
            }
        }
        DispatchQueue.main.asyncAfter(deadline:.now()+0.12) { [weak self] in self?.watch(token) }
    }
    private func requestBuffer(_ source:PCMFeed) {
        source.worker.async { [weak self,weak source] in
            guard let s = source,let buffer = s.read() else {return}
            DispatchQueue.main.async {
                guard let p = self,p.feed === s else {return}
                let first = s.submitted == 0
                if first {
                    s.format = buffer.format
                    p.length = Double(p.current.int("duration_secs"))
                    p.offset = 0
                    p.engine.disconnectNodeOutput(p.node)
                    p.engine.connect(p.node,to:p.eq,format:buffer.format)
                    p.updateEQ()
                }
                s.submitted += AVAudioFramePosition(buffer.frameLength)
                p.node.scheduleBuffer(buffer,completionCallbackType:.dataPlayedBack) { [weak p,weak s] _ in
                    DispatchQueue.main.async {
                        if let owner = p,let s = s,owner.feed === s {owner.requestBuffer(s)}
                    }
                }
                if first {
                    p.loading = false
                    if p.desiredPlay {p.resume();p.recordStart()} else {p.publish()}
                }
            }
        }
    }
    private func queueFile(_ f:AVAudioFile,_ start:AVAudioFramePosition) {
        let token = segment
        node.scheduleSegment(f,startingFrame:start,frameCount:AVAudioFrameCount(clamping:f.length-start),at:nil,completionCallbackType:.dataPlayedBack) { [weak self] _ in
            DispatchQueue.main.async {
                guard let p = self,p.segment == token,p.playing else {return}
                p.select("complete")
            }
        }
    }
    private func finishAudio(_ audio:Object) {
        pendingRequest = nil
        loading = false
        let early = feed
        feed = nil
        if audio.str("via").hasPrefix("备用") {message = audio.str("via")}
        do {
            let path = audio.str("uri")
            guard !path.isEmpty else {throw MusicError(text:audio.str("error"))}
            let f = try AVAudioFile(forReading: URL(fileURLWithPath:path))
            guard f.length > 0 else { throw MusicError(text:"音频为空") }
            file = f
            length = Double(f.length)/f.processingFormat.sampleRate
            if let s = early, s.id == audio.int("stream"),s.submitted > 0,s.submitted < f.length,
               s.format?.isEqual(f.processingFormat) == true,seekWhenReady == nil {
                // Continue immediately after the frames already submitted to the node.
                queueFile(f,s.submitted)
                publish()
                return
            }
            let from = seekWhenReady ?? (early?.id == audio.int("stream") ? progress : 0)
            seekWhenReady = nil
            node.stop();engine.stop()
            engine.disconnectNodeOutput(node)
            engine.connect(node,to:eq,format:f.processingFormat)
            updateEQ()
            schedule(from,play:desiredPlay)
            recordStart()
        } catch {
            node.stop();engine.stop();playing = false;file = nil;progress = 0
            message = error.localizedDescription
            publish()
        }
    }
    func select(_ op:String,_ index:Int = 0, key:String? = nil) {
        let result = Core.call(op,["key":key ?? list,"i":index])
        if !result.str("error").isEmpty {message = result.str("error");return}
        guard var track = result["current"] as? Object else { message = "请先选择歌曲"; return }
        stamp += 1; segment += 1
        let token = stamp
        feed = nil;pendingRequest = nil;desiredPlay = true;started = false;seekWhenReady = nil;lastWarmSecond = -1
        node.stop(); engine.stop(); file = nil
        playing = false; loading = true; state = result; progress = 0; length = 0; lines = []
        publish()
        track["request"] = Core.call("source_begin")["request"]
        let requestedTrack = track
        if !track.str("id").hasPrefix("local://") {pendingRequest = track.int("request");watch(token)}
        Core.network.cancelAllOperations()
        Core.network.addOperation {
            let audio = Core.call("audio",requestedTrack)
            DispatchQueue.main.async {
                guard self.stamp == token else { return }
                self.finishAudio(audio)
            }
        }
        DispatchQueue.global(qos:.utility).async {
            let l = Core.call("lyrics",requestedTrack).rows("lines")
            DispatchQueue.main.async { if self.stamp == token { self.lines = l } }
        }
    }
    func schedule(_ t:Double,play:Bool) {
        guard t.isFinite else {return}
        desiredPlay = play
        guard let f = file,f.length > 0 else {
            if pendingRequest != nil {
                seekWhenReady = min(length,max(0,t));node.stop();playing = false
                feed = nil;loading = true;progress = seekWhenReady ?? 0;publish()
            }
            return
        }
        segment += 1
        node.stop()
        let start = min(f.length-1,max(0,Int64(min(length,t)*f.processingFormat.sampleRate)))
        offset = Double(start)/f.processingFormat.sampleRate; progress = offset
        queueFile(f,start)
        if play {resume()} else {publish()}
    }
    private var lastWarmSecond = -1
    func tick() {
        if playing,let now = node.lastRenderTime,let t = node.playerTime(forNodeTime:now) {
            progress = min(length,offset + Double(t.sampleTime)/t.sampleRate)
            if progress.isFinite, length.isFinite, Int(progress) != lastWarmSecond {
                lastWarmSecond = Int(progress)
                _ = Core.call("warm",["pos":Int(progress),"total":Int(length)])
            }
        }
    }
    func resume() {
        desiredPlay = true
        guard file != nil || (feed?.submitted ?? 0) > 0 else { if !loading {select("state")};return }
        do {
            #if os(iOS)
            let session = AVAudioSession.sharedInstance()
            try session.setCategory(.playback,mode:.default)
            try session.setActive(true)
            #endif
            if !engine.isRunning { try engine.start() }
            node.play(); playing = true; publish();recordStart()
        } catch { message = error.localizedDescription; playing = false }
    }
    func pause() { desiredPlay = false;tick();node.pause();playing = false;publish() }
    func toggle() { if playing {pause()} else {resume()} }
    private func publish() {
        let info = MPNowPlayingInfoCenter.default()
        info.nowPlayingInfo = [MPMediaItemPropertyTitle:current.str("title"),MPMediaItemPropertyArtist:current.str("artist"),MPMediaItemPropertyPlaybackDuration:length,MPNowPlayingInfoPropertyElapsedPlaybackTime:progress,MPNowPlayingInfoPropertyPlaybackRate:playing ? 1.0 : 0.0]
        #if os(macOS)
        info.playbackState = playing ? .playing : .paused
        #endif
    }
    private func remote() {
        let cc = MPRemoteCommandCenter.shared()
        func on(_ command:MPRemoteCommand,_ action:@escaping (Player)->Void) {
            command.isEnabled = true
            command.addTarget { [weak self] _ in
                DispatchQueue.main.async { if let p = self {action(p)} }
                return .success
            }
        }
        on(cc.playCommand){$0.resume()};on(cc.pauseCommand){$0.pause()}
        on(cc.togglePlayPauseCommand){$0.toggle()}
        on(cc.nextTrackCommand){$0.select("next")};on(cc.previousTrackCommand){$0.select("prev")}
        cc.changePlaybackPositionCommand.isEnabled = true
        cc.changePlaybackPositionCommand.addTarget { [weak self] e in
            guard let e = e as? MPChangePlaybackPositionCommandEvent else {return .commandFailed}
            DispatchQueue.main.async {if let p = self {p.schedule(e.positionTime,play:p.playing)}}
            return .success
        }
    }
}

extension Player: UNUserNotificationCenterDelegate {
    func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification, withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void) {
        completionHandler([.list, .banner])
    }
    func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse, withCompletionHandler completionHandler: @escaping () -> Void) {
        if response.notification.request.identifier == notificationID && response.actionIdentifier == UNNotificationDefaultActionIdentifier {
            DispatchQueue.main.async { self.checkUpdate() }
        }
        completionHandler()
    }
}
