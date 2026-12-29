//! Devices share a settings tab. File selection and validation run off the GUI.
use super::*;
use resolver::peer;
use serde_json::{json, Value};
fn txt<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn public_status(lang: Lang, status: &str) -> &str {
    if matches!(lang, Lang::En) {
        match status {
            "本次已关闭 · 无法保存设置" => "Off for now · Cannot save",
            "公共加速已关闭" => "Public acceleration is off",
            "启动失败 · 使用原站" => "Unavailable · Using source",
            "已连接 · 自动加速" => "Connected · Automatic acceleration",
            "仅出站发现 · 原站可用" => "Outbound discovery · Source available",
            "正在发现节点 · 无节点时直连原站" => "Finding peers · Direct fallback",
            "在线" => "Online",
            _ => status,
        }
    } else {
        status
    }
}
fn number(v: &Value, k: &str) -> u64 {
    v[k].as_u64().unwrap_or_default()
}
fn rows<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map_or(&[], |v| v.as_slice())
}
fn short(label: &str, cap: usize) -> String {
    let mut i = label.chars();
    let mut s = i.by_ref().take(cap).collect::<String>();
    if i.next().is_some() {
        s.push('…')
    }
    s
}
#[derive(Default)]
pub(super) struct Panel {
    last: Option<Instant>,
    state: Value,
    name: String,
    address: String,
    notice: String,
    picking: bool,
    rights: bool,
    confirm: String,
    edit_peer: String,
    peer_addr: String,
    list_page: usize,
    shares_page: usize,
}
impl Panel {
    pub fn new() -> Self {
        let mut panel = Self::default();
        panel.apply(json!({}));
        if panel.state["enabled"] == true {
            match crate::vault::unlock_peer() {
                Ok(()) => panel.apply(json!({})),
                Err(e) => panel.notice = e,
            }
        }
        panel.name = txt(&panel.state, "name").into();
        panel
    }
    fn apply(&mut self, args: Value) {
        if args["action"].is_string() {
            self.notice.clear()
        }
        if args["action"] == "enabled" && args["on"] == true {
            if let Err(e) = crate::vault::unlock_peer() {
                self.notice = e;
                return;
            }
        }
        match peer::command(&args) {
            Ok(v) => self.state = v,
            Err(e) => self.notice = e,
        }
        self.last = Some(Instant::now());
    }
    pub fn finish(&mut self, r: Result<String, String>) {
        self.picking = false;
        self.last = None;
        self.notice = r.unwrap_or_else(|e| e)
    }
    fn refresh(&mut self, ctx: &egui::Context) {
        if self
            .last
            .is_none_or(|v| v.elapsed() > Duration::from_millis(650))
        {
            self.apply(json!({}))
        }
        if self.state["enabled"] == true || self.state["mesh_enabled"] == true {
            ctx.request_repaint_after(Duration::from_millis(700))
        }
    }
}
fn share_selected(lang: Lang) -> Result<String, String> {
    let files = crate::local::pick()
        .map_err(|_| t(lang, "无法打开文件选择器", "File picker unavailable"))?;
    if files.is_empty() {
        return Ok(String::new());
    }
    let n = files.len();
    let mut sent = 0;
    let mut error = String::new();
    for path in files {
        match peer::command(&json!({"action":"share","path":path,"authorized":true})) {
            Ok(_) => sent += 1,
            Err(e) => error = e,
        }
    }
    Ok(format!(
        "{}  {sent} / {n}  {error}",
        t(lang, "已添加", "Added")
    ))
}
fn pager(ui: &mut egui::Ui, pal: Pal, page: &mut usize, count: usize) -> std::ops::Range<usize> {
    let pages = count.div_ceil(12).max(1);
    *page = (*page).min(pages - 1);
    if pages > 1 {
        ui.horizontal(|ui| {
            if pill_button(ui, pal, "‹", false).clicked() {
                *page = page.saturating_sub(1)
            }
            ui.label(format!("{} / {pages}", *page + 1));
            if pill_button(ui, pal, "›", false).clicked() {
                *page = (*page + 1).min(pages - 1)
            }
        });
    }
    *page * 12..count.min((*page + 1) * 12)
}
impl MusicApp {
    pub(super) fn device_page(&mut self, ui: &mut egui::Ui, pal: Pal, ctx: &egui::Context) {
        let lang = self.lang();
        let tr = |z, e| t(lang, z, e);
        let panel = &mut self.devices;
        panel.refresh(ctx);
        let v = &panel.state;
        let mut action = None;
        let mut play = None;
        let mut mesh = v["mesh_enabled"] == true;
        if toggle_row(
            ui,
            pal,
            tr("公共 P2P 加速", "Public P2P acceleration"),
            tr(
                "自动发现公网节点，无需配对",
                "Automatically find public peers, no pairing needed",
            ),
            &mut mesh,
        ) {
            action = Some(json!({"action":"mesh_enabled","on":mesh}));
        }
        island_card(pal, 14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let peers = format!(
                "{}  ·  {} {}",
                public_status(lang, txt(v, "mesh_status")),
                tr("可用节点", "Available peers"),
                number(v, "mesh_peers")
            );
            let traffic = format!(
                "{}    ↑ {}    ↓ {}    ·    {} 512 KiB/s",
                tr("本次传输", "Session"),
                storage::format_bytes(number(v, "mesh_up")),
                storage::format_bytes(number(v, "mesh_down")),
                tr("上传上限", "Upload cap")
            );
            ui.label(RichText::new(peers).size(14.).strong().color(if mesh {
                pal.accent
            } else {
                pal.dim
            }));
            ui.label(RichText::new(traffic).size(12.).color(pal.dim));
        });
        ui.label(
            RichText::new(tr(
                "交换音源测速与成功率汇总，帮助在线播放和下载选源。仅收发经校验的公有领域和 CC0 录音。其他节点可见你的 IP 和文件标识。",
                "Peers share source speed and success rates to help choose a source for playback and downloads. Only verified public domain and CC0 audio is exchanged. Peers can see your IP and file identifiers.",
            ))
            .size(12.5)
            .color(pal.dim),
        );
        ui.add_space(6.);
        let active = v["active"] == true;
        let enabled = v["enabled"] == true;
        let pairing = number(v, "pairing");
        let mut on = enabled;
        let status = if active {
            txt(v, "address")
        } else if enabled {
            txt(v, "blocked")
        } else {
            tr(
                "配对后共享指定文件",
                "Pair your devices to share selected files",
            )
        };
        if toggle_row(
            ui,
            pal,
            tr("私人设备互联", "Private device links"),
            status,
            &mut on,
        ) {
            action = Some(json!({"action":"enabled","on":on}));
            panel.rights = false;
        }
        if !enabled {
            ui.label(RichText::new(tr("双方确认配对后，可分别开启上传和接收。公共节点无法获取你的本地文件、私人歌单或账号。","After pairing, you can enable uploads and downloads separately. Public peers cannot access your local files, playlists or accounts.")).color(pal.dim).size(12.5));
        }
        if !panel.notice.is_empty() || (enabled && !txt(v, "status").is_empty()) {
            let msg = if !panel.notice.is_empty() {
                panel.notice.as_str()
            } else {
                txt(v, "status")
            };
            ui.label(RichText::new(msg).color(pal.accent).size(13.));
        }
        if enabled {
            setting_row(ui, pal, tr("设备名称", "Device name"), "", |ui| {
                if pill_button(ui, pal, tr("保存", "Save"), false).clicked() {
                    action = Some(json!({"action":"rename","id":panel.name}))
                }
                let w = (ui.available_width() - 130.).clamp(96., 190.);
                egui::Frame::new()
                    .fill(pal.input)
                    .inner_margin(Margin::symmetric(12, 6))
                    .corner_radius(12)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut panel.name)
                                .frame(false)
                                .char_limit(48)
                                .desired_width(w)
                                .hint_text("Rust Music"),
                        );
                    });
            });
            setting_row(
                ui,
                pal,
                tr("设备配对", "Pair devices"),
                if pairing > 0 {
                    tr("仅在倒计时内可发现", "Visible during countdown")
                } else {
                    tr("两台设备都要开启配对窗口", "Open on both devices")
                },
                |ui| {
                    let caption = if pairing > 0 {
                        format!("{}  {pairing}s", tr("关闭", "Close"))
                    } else {
                        tr("开始配对", "Pair").into()
                    };
                    if pill_button(ui, pal, &caption, pairing == 0).clicked() {
                        action = Some(json!({"action":"pairing","on":pairing==0}))
                    }
                },
            );
            let pending = &v["pending"];
            if pending.is_object() {
                island_card(pal, 14).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(format!(
                        "{}   ·   {} s",
                        txt(pending, "name"),
                        number(pending, "left")
                    ));
                    ui.label(
                        RichText::new(txt(pending, "code"))
                            .size(24.)
                            .strong()
                            .color(pal.accent),
                    );
                    ui.label(tr(
                        "逐组核对另一台设备显示的验证码，一致后双方分别确认。",
                        "Check every group on both screens before approving.",
                    ));
                    ui.horizontal(|ui| {
                        if pending["approved"] == true {
                            ui.label(tr("正在等待另一端确认…", "Waiting for peer…"));
                        } else if pill_button(ui, pal, tr("一致，确认配对", "Codes match"), true)
                            .clicked()
                        {
                            action =
                                Some(json!({"action":"approve","id":pending["code"],"on":true}))
                        }
                        if pill_button(ui, pal, tr("拒绝", "Reject"), false).clicked() {
                            action =
                                Some(json!({"action":"approve","id":pending["code"],"on":false}))
                        }
                    });
                });
            } else if pairing > 0 {
                for d in rows(v, "nearby") {
                    ui.push_id(txt(d, "addr"), |ui| {
                        setting_row(ui, pal, &short(txt(d, "name"), 18), txt(d, "addr"), |ui| {
                            if pill_button(ui, pal, tr("配对", "Pair"), true).clicked() {
                                action = Some(json!({"action":"pair","id":d["addr"]}))
                            }
                        })
                    });
                }
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut panel.address)
                            .char_limit(32)
                            .desired_width(200.)
                            .hint_text("192.168.1.20:49156"),
                    );
                    if pill_button(ui, pal, tr("按地址配对", "Enter address"), false).clicked()
                    {
                        action = Some(json!({"action":"pair","id":panel.address}))
                    }
                });
            }
            ui.add_space(5.);
            section(ui, pal, tr("传输权限", "Transfer permissions"));
            for (flag, title, desc) in [
                (
                    "wan",
                    tr("允许跨网直连", "Allow public IPs"),
                    tr(
                        "限可信 IPv4 地址，配对时仍需核对验证码",
                        "For trusted IPv4 peers. Verify codes on both devices.",
                    ),
                ),
                (
                    "download",
                    tr("接收与播放", "Receive and play"),
                    tr(
                        "仅浏览已配对设备授权的音乐",
                        "Only approved files on paired devices",
                    ),
                ),
                (
                    "upload",
                    tr("授权文件上传", "Share selected files"),
                    tr(
                        "已配对设备可读取下方选定的原始文件",
                        "Paired devices can access selected copies",
                    ),
                ),
            ] {
                let mut allowed = v[flag] == true;
                if toggle_row(ui, pal, title, desc, &mut allowed) {
                    action = Some(json!({"action":flag,"on":allowed}));
                    panel.rights = false
                }
            }
        }
        if enabled || !rows(v, "peers").is_empty() {
            ui.add_space(5.);
            ui.horizontal(|ui| {
                section(
                    ui,
                    pal,
                    &format!("{}   {}", tr("已配对", "Paired"), rows(v, "peers").len()),
                );
                if active
                    && v["refreshing"] != true
                    && pill_button(ui, pal, tr("刷新曲库", "Refresh"), false).clicked()
                {
                    action = Some(json!({"action":"refresh"}))
                }
                if v["refreshing"] == true {
                    ui.spinner();
                }
            });
            for p in rows(v, "peers") {
                let id = txt(p, "id");
                let paused = p["paused"] == true;
                let title = format!(
                    "{}   {}",
                    if paused {
                        tr("已暂停", "Paused")
                    } else if p["online"] == true {
                        tr("在线", "Online")
                    } else {
                        tr("离线", "Offline")
                    },
                    short(txt(p, "name"), 14)
                );
                let desc = format!(
                    "{}    ↑ {}   ↓ {}",
                    txt(p, "addr"),
                    storage::format_bytes(number(p, "up")),
                    storage::format_bytes(number(p, "down"))
                );
                ui.push_id(id,|ui|{
                    setting_row(ui,pal,&title,&desc,|ui|{
                        let open=panel.edit_peer==id;
                        if pill_button(ui,pal,if open{tr("收起","Close")}else{tr("管理","Manage")},false).clicked(){
                            panel.edit_peer=if open{String::new()}else{id.into()};
                            panel.peer_addr=txt(p,"addr").into();
                            panel.confirm.clear()
                        }
                        if pill_button(ui,pal,if paused{tr("恢复","Resume")}else{tr("暂停","Pause")},false).clicked(){
                            action=Some(json!({"action":"pause_peer","id":id,"on":!paused}))
                        }
                    });
                    if panel.edit_peer==id{
                        island_card(pal,14).show(ui,|ui|{
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(format!("{}   ·   ↑ {}/s    ↓ {}/s",short(id,12),storage::format_bytes(number(p,"up_rate")),storage::format_bytes(number(p,"down_rate")))).size(12.).color(pal.dim));
                            ui.horizontal_wrapped(|ui|{
                                ui.add(egui::TextEdit::singleline(&mut panel.peer_addr).char_limit(32).desired_width(170.));
                                ui.add_enabled_ui(active&&!paused,|ui|{
                                    if pill_button(ui,pal,tr("验证并重连","Reconnect"),true).clicked(){action=Some(json!({"action":"reconnect","id":id,"addr":panel.peer_addr}))}
                                });
                                let confirmed=panel.confirm==id;
                                if pill_button(ui,pal,if confirmed{tr("确认移除","Confirm")}else{tr("取消配对","Unpair")},false).clicked(){
                                    if confirmed{action=Some(json!({"action":"forget","id":id}));panel.confirm.clear();panel.edit_peer.clear()}else{panel.confirm=id.into()}
                                }
                            });
                        });
                    }
                });
            }
        }

        if enabled && v["upload"] == true {
            ui.add_space(5.);
            section(ui, pal, tr("我的共享", "My shares"));
            ui.label(RichText::new(tr("复制选中的原始音频，包含文件内的标签与封面。支持 MP3、FLAC、WAV、M4A，单个文件最多 160 MiB。","Original audio with embedded tags and artwork. MP3, FLAC, WAV or M4A up to 160 MiB each.")).size(12.).color(pal.dim));
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(
                    &mut panel.rights,
                    tr("我有权分享所选文件", "I have permission to share"),
                );
                ui.add_enabled_ui(panel.rights && !panel.picking, |ui| {
                    if pill_button(ui, pal, tr("选择音乐", "Choose files"), true).clicked() {
                        panel.rights = false;
                        panel.picking = true;
                        panel.notice = tr("正在添加…", "Adding…").into();
                        let tx = self.bg_tx.clone();
                        let ctx = ctx.clone();
                        thread::spawn(move || {
                            let _ = tx.send(BgMsg::FileShare(share_selected(lang)));
                            ctx.request_repaint();
                        });
                    }
                });
            });
        } else if !rows(v, "shared").is_empty() {
            section(ui, pal, tr("我的共享 · 已暂停", "My shares · paused"));
        }
        let shared = rows(v, "shared");
        for i in pager(ui, pal, &mut panel.shares_page, shared.len()) {
            let item = &shared[i];
            ui.push_id(("shared", i), |ui| {
                setting_row(
                    ui,
                    pal,
                    &short(txt(item, "title"), 20),
                    &storage::format_bytes(number(item, "size")),
                    |ui| {
                        if pill_button(ui, pal, tr("停止共享", "Remove share"), false).clicked()
                        {
                            action = Some(json!({"action":"unshare","id":item["id"]}))
                        }
                    },
                )
            });
        }
        let tracks = rows(v, "tracks");
        if enabled && v["download"] == true || !tracks.is_empty() {
            ui.add_space(5.);
            section(
                ui,
                pal,
                &format!("{}   {}", tr("共享曲库", "Shared library"), tracks.len()),
            );
            if tracks.is_empty() {
                ui.label(
                    RichText::new(tr(
                        "请在另一端添加授权音乐，然后刷新曲库。",
                        "Share files on the other device, then refresh.",
                    ))
                    .color(pal.dim),
                );
            }
        }
        let p = &v["progress"];
        if number(v, "partials") > 0 && !p.is_object() {
            setting_row(
                ui,
                pal,
                &format!(
                    "{}  {}",
                    tr("未完成的下载", "Incomplete"),
                    number(v, "partials")
                ),
                &format!(
                    "{}  {}",
                    tr("预留", "Reserved"),
                    storage::format_bytes(number(v, "reserved"))
                ),
                |ui| {
                    let confirm = panel.confirm == "clear_partial";
                    if pill_button(
                        ui,
                        pal,
                        if confirm {
                            tr("确认清理", "Confirm")
                        } else {
                            tr("清理", "Clear")
                        },
                        false,
                    )
                    .clicked()
                    {
                        if confirm {
                            action = Some(json!({"action":"clear_partial"}));
                            panel.confirm.clear()
                        } else {
                            panel.confirm = "clear_partial".into()
                        }
                    }
                },
            );
        }
        if p.is_object() {
            let desc = format!(
                "{} {}  ·  {} / {} {}  ·  {} {}",
                number(p, "workers"),
                if number(p, "workers") == 1 {
                    tr("个节点", "peer")
                } else {
                    tr("个节点", "peers")
                },
                number(p, "pieces"),
                number(p, "blocks"),
                tr("块", "pieces"),
                tr("已续传", "Resumed"),
                storage::format_bytes(number(p, "resumed"))
            );
            ui.label(RichText::new(desc).size(13.).color(pal.dim));
            let ratio = number(p, "done") as f32 / number(p, "total").max(1) as f32;
            ui.horizontal(|ui| {
                ui.add(
                    egui::ProgressBar::new(ratio)
                        .desired_height(9.)
                        .desired_width(ui.available_width() - 160.)
                        .fill(pal.accent),
                );
                ui.label(
                    RichText::new(format!("{:.0}%", ratio * 100.))
                        .strong()
                        .color(pal.text),
                );
                if pill_button(ui, pal, tr("暂停", "Pause"), false).clicked() {
                    action = Some(json!({"action":"cancel"}))
                }
            });
        }
        for i in pager(ui, pal, &mut panel.list_page, tracks.len()) {
            let item = &tracks[i];
            let saved = item["saved"] == true;
            let mut detail = format!(
                "{}  ·  {}  ·  {} {}",
                txt(item, "ext").to_uppercase(),
                storage::format_bytes(number(item, "size")),
                number(item, "peers"),
                if number(item, "peers") == 1 {
                    tr("个节点", "peer")
                } else {
                    tr("个节点", "peers")
                }
            );
            if saved {
                detail.push_str(tr("  ·  已离线", "  ·  Saved"))
            }
            ui.push_id(("tracks", i), |ui| {
                setting_row(ui, pal, &short(txt(item, "name"), 16), &detail, |ui| {
                    let id = txt(item, "id");
                    if saved {
                        let confirmed = panel.confirm == id;
                        if pill_button(
                            ui,
                            pal,
                            if confirmed {
                                tr("确认删除", "Confirm")
                            } else {
                                tr("删除副本", "Delete")
                            },
                            false,
                        )
                        .clicked()
                        {
                            if confirmed {
                                action = Some(json!({"action":"delete","id":id}));
                                panel.confirm.clear()
                            } else {
                                panel.confirm = id.into()
                            }
                        }
                    } else if !p.is_object()
                        && pill_button(
                            ui,
                            pal,
                            if item["partial"] == true {
                                tr("继续保存", "Resume")
                            } else {
                                tr("离线保存", "Save")
                            },
                            false,
                        )
                        .clicked()
                    {
                        action = Some(json!({"action":"save","id":id}))
                    }
                    if pill_button(ui, pal, tr("播放", "Play"), true).clicked() {
                        play = Some(format!("peer://{id}"))
                    }
                })
            });
        }
        {
            ui.add_space(5.);
            section(
                ui,
                pal,
                tr(
                    "私人互联的带宽与存储",
                    "Private links · Bandwidth & storage",
                ),
            );
            let traffic = &v["traffic"];
            let info = format!(
                "↑ {}/s     ↓ {}/s     ·     {} {}/{}",
                storage::format_bytes(number(traffic, "up_rate")),
                storage::format_bytes(number(traffic, "down_rate")),
                tr("连接", "Links"),
                number(v, "active_count"),
                number(v, "connections")
            );
            let session = format!(
                "{}    ↑ {}    ↓ {}",
                tr("本次运行", "Session"),
                storage::format_bytes(number(traffic, "session_up")),
                storage::format_bytes(number(traffic, "session_down"))
            );
            let totals = format!(
                "{}    ↑ {}    ↓ {}",
                tr("累计流量", "Total"),
                storage::format_bytes(number(traffic, "up")),
                storage::format_bytes(number(traffic, "down"))
            );
            island_card(pal, 14).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(info).size(16.).strong().color(pal.accent));
                ui.label(RichText::new(session).size(12.).color(pal.dim));
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(totals).size(12.).color(pal.dim));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let confirmed = panel.confirm == "reset_stats";
                        if pill_button(
                            ui,
                            pal,
                            if confirmed {
                                tr("确认清零", "Confirm")
                            } else {
                                tr("清零", "Reset")
                            },
                            false,
                        )
                        .clicked()
                        {
                            if confirmed {
                                action = Some(json!({"action":"reset_stats"}));
                                panel.confirm.clear()
                            } else {
                                panel.confirm = "reset_stats".into()
                            }
                        }
                    });
                });
            });
            let speeds: &[u64] = &[
                0, 64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536,
            ];
            let bytes = storage::format_bytes(number(v, "used"));
            let reserved = format!("{} {bytes}", tr("已用与预留", "Used incl. reservations"));
            for (field, title, detail, options) in [
                ("up_limit", tr("上传限速", "Upload limit"), "", speeds),
                ("down_limit", tr("下载限速", "Download limit"), "", speeds),
                (
                    "connections",
                    tr("并发连接上限", "Maximum connections"),
                    "",
                    &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12][..],
                ),
                (
                    "quota",
                    tr("共享空间上限", "Device storage"),
                    reserved.as_str(),
                    &[1, 2, 4, 8, 16, 0][..],
                ),
            ] {
                let value = number(v, field);
                let label = |n: u64| {
                    if n == 0 {
                        tr("不限", "Unlimited").to_owned()
                    } else {
                        match field {
                            "connections" => n.to_string(),
                            "quota" => format!("{n} GiB"),
                            _ if n >= 1024 && n % 1024 == 0 => format!("{} MiB/s", n / 1024),
                            _ => format!("{n} KiB/s"),
                        }
                    }
                };
                setting_row(ui, pal, title, detail, |ui| {
                    ui.spacing_mut().interact_size.y = 30.;
                    ui.spacing_mut().button_padding.x = 10.;
                    ui.visuals_mut().widgets.inactive.weak_bg_fill = pal.input;
                    ui.visuals_mut().widgets.inactive.corner_radius = CornerRadius::same(12);
                    egui::ComboBox::from_id_salt(field)
                        .width(125.)
                        .selected_text(label(value))
                        .show_ui(ui, |ui| {
                            for n in options {
                                if ui.selectable_label(value == *n, label(*n)).clicked() {
                                    action = Some(json!({"action":"limit","id":field,"value":n}))
                                }
                            }
                        });
                });
            }
        }
        if let Some(cmd) = action {
            let renamed = cmd["action"] == "rename";
            panel.apply(cmd);
            if renamed {
                panel.name = txt(&panel.state, "name").into()
            }
        }
        if let Some(id) = play {
            let list = peer::listing();
            if let Some(index) = list.iter().position(|s| s.id == id) {
                self.play_from_list(&list, index, ctx)
            } else {
                self.devices.notice = tr("共享曲目已离线", "Track is offline").into()
            }
        }
    }
}

#[cfg(test)]
fn simulated_state() -> Value {
    json!({
      "mesh_enabled":true,"mesh_status":"在线","mesh_peers":3,"mesh_up":929123,"mesh_down":7200000,
      "name":"Rust Music 721EA0","enabled":true,"active":true,"address":"192.168.1.23:49156","port":49156,
      "upload":true,"download":true,"wan":false,"wifi":true,"save_power":true,
      "up_limit":512,"down_limit":0,"connections":4,"quota":2,"reserved":12900000,"partials":1,
      "traffic":{"up":99988877,"down":212223334,"session_up":2740000,"session_down":28600000,"up_rate":72400,"down_rate":1058000},
      "used":105810123,"active_count":2,"pairing":0,"pending":null,"nearby":[],
      "peers":[{"name":"书房电脑","id":"ef93fea956aa","addr":"192.168.1.99:49156","online":true,"up":1821000,"down":17223400},
               {"name":"测试手机","id":"edc0049c4e66","addr":"192.168.1.12:49156","online":true,"up":919000,"down":11376600}],
      "tracks":[{"name":"合成测试 · 无声片段 01","id":"testa","peers":2,"size":12900000,"ext":"flac","saved":false,"partial":true},
                {"name":"清晨的鸟鸣 · 现场录音","id":"testb","peers":1,"size":9828000,"ext":"wav","saved":true}],
      "shared":[{"title":"阳台雨声 · 现场录音","id":"testc","size":83082123}],
      "progress":{"id":"testa","done":7180120,"total":12900000,"workers":2,"resumed":1572864,"pieces":27,"blocks":50},
      "status":"","blocked":"","refreshing":false
    })
}

#[cfg(test)]
fn settings_frame(dark: bool, width: f32, lang: Lang) -> (egui::Context, egui::FullOutput) {
    let ctx = egui::Context::default();
    let mut app = MusicApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    app.tray = None;
    app.settings_page = 2;
    app.saved.settings.language = lang;
    app.devices.state = simulated_state();
    app.devices.name = "Rust Music 721EA0".into();
    app.devices.last = Some(Instant::now());
    apply_theme(&ctx, dark);
    let pal = palette(dark);
    let draw = |app: &mut MusicApp| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(width, 1700.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(pal.canvas).inner_margin(18))
                    .show(ctx, |ui| {
                        app.render_settings(ui, pal, ctx);
                    });
            },
        )
    };
    let mut a = draw(&mut app);
    a.append(draw(&mut app));
    (ctx, a)
}

#[test]
fn device_settings_are_reachable_without_activating_a_network() {
    for (dark, width, lang, required) in [
        (
            false,
            650.,
            Lang::Zh,
            [
                "公共 P2P 加速",
                "私人设备互联",
                "可用节点 3",
                "上传限速",
                "已配对",
                "停止共享",
            ],
        ),
        (
            true,
            540.,
            Lang::En,
            [
                "Public P2P acceleration",
                "Private device links",
                "Available peers 3",
                "Upload limit",
                "Paired",
                "Remove share",
            ],
        ),
    ] {
        let (_, frame) = settings_frame(dark, width, lang);
        let labels = frame
            .shapes
            .iter()
            .filter_map(|v| match &v.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>();
        for label in &required {
            assert!(
                labels.iter().any(|t| t.contains(label)),
                "missing {label}: {labels:?}"
            )
        }
        assert!(labels.iter().any(|s| s.contains("512 KiB/s")));
        assert!(labels.iter().any(|s| s.contains("192.168.1.99")));
        assert!(labels.iter().any(|s| s.contains("27 / 50")));
    }
}
