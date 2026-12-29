use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Lang {
    #[default]
    Zh,
    En,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Platform {
    Local,
    Kuwo,
    QQ,
    Netease,
    Open,
    Kugou,
    Migu,
}

impl Platform {
    pub fn short(&self) -> &'static str {
        match self {
            Platform::Local => "本地",
            Platform::Kuwo => "S1",
            Platform::QQ => "S2",
            Platform::Netease => "S3",
            Platform::Open => "公开",
            Platform::Kugou => "S4",
            Platform::Migu => "S5",
        }
    }

    pub fn cache_prefix(&self) -> &'static str {
        match self {
            Platform::Local => "LC",
            Platform::Kuwo => "KW",
            Platform::QQ => "QQ",
            Platform::Netease => "WY",
            Platform::Open => "OA",
            Platform::Kugou => "KG",
            Platform::Migu => "MG",
        }
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.short())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchFilter {
    All,
    Kuwo,
    QQ,
    Netease,
    Open,
    Kugou,
    Migu,
}

impl SearchFilter {
    pub fn label(&self, lang: Lang) -> &'static str {
        match (self, lang) {
            (SearchFilter::Open, Lang::Zh) => "开放曲库",
            (SearchFilter::Open, Lang::En) => "Open catalogs",
            (SearchFilter::All, Lang::Zh) => "综合搜索",
            (SearchFilter::Kuwo, Lang::Zh) => "源一",
            (SearchFilter::QQ, Lang::Zh) => "源二",
            (SearchFilter::Netease, Lang::Zh) => "源三",
            (SearchFilter::Kugou, Lang::Zh) => "源四",
            (SearchFilter::Migu, Lang::Zh) => "源五",
            (SearchFilter::All, Lang::En) => "General",
            (SearchFilter::Kuwo, Lang::En) => "Src 1",
            (SearchFilter::QQ, Lang::En) => "Src 2",
            (SearchFilter::Netease, Lang::En) => "Src 3",
            (SearchFilter::Kugou, Lang::En) => "Src 4",
            (SearchFilter::Migu, Lang::En) => "Src 5",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    Q128k,
    Q320k,
    Flac,
}

impl Quality {
    pub fn as_str(&self) -> &'static str {
        match self {
            Quality::Q128k => "128k",
            Quality::Q320k => "320k",
            Quality::Flac => "flac",
        }
    }

    pub fn label(&self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Quality::Q128k, Lang::Zh) => "标准 128k",
            (Quality::Q320k, Lang::Zh) => "极高 320k",
            (Quality::Flac, Lang::Zh) => "无损 FLAC",
            (Quality::Q128k, Lang::En) => "128k",
            (Quality::Q320k, Lang::En) => "320k",
            (Quality::Flac, Lang::En) => "FLAC",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayMode {
    ListLoop,
    SingleLoop,
    Shuffle,
}

impl PlayMode {
    pub fn next(&self) -> Self {
        match self {
            PlayMode::ListLoop => PlayMode::SingleLoop,
            PlayMode::SingleLoop => PlayMode::Shuffle,
            PlayMode::Shuffle => PlayMode::ListLoop,
        }
    }

    pub fn label(&self, lang: Lang) -> &'static str {
        match (self, lang) {
            (PlayMode::ListLoop, Lang::Zh) => "列表循环",
            (PlayMode::SingleLoop, Lang::Zh) => "单曲循环",
            (PlayMode::Shuffle, Lang::Zh) => "随机播放",
            (PlayMode::ListLoop, Lang::En) => "List Loop",
            (PlayMode::SingleLoop, Lang::En) => "Repeat One",
            (PlayMode::Shuffle, Lang::En) => "Shuffle",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KugouIds {
    pub song: String,
    pub album: String,
    pub hq: Option<String>,
    pub sq: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Song {
    pub platform: Platform,
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: u64,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kugou: Option<Box<KugouIds>>,
}

impl Song {
    /// Provider identifiers are metadata, never arbitrary URLs from a playlist.
    pub(crate) fn catalog_id(&self) -> Option<(&'static str, &str)> {
        let id = self.id.as_str();
        if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        let numeric = id.bytes().all(|b| b.is_ascii_digit());
        let provider = match self.platform {
            Platform::Kuwo if numeric => "kw",
            Platform::QQ => "tx",
            Platform::Netease if numeric => "wy",
            Platform::Kugou if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) => "kg",
            Platform::Migu => "mg",
            _ => return None,
        };
        Some((provider, id))
    }

    /// User-initiated navigation only. No temporary audio links or login state.
    pub(crate) fn official_url(&self) -> Option<String> {
        let (provider, id) = self.catalog_id()?;
        Some(match provider {
            "kw" => format!("https://www.kuwo.cn/play_detail/{id}"),
            "tx" => format!("https://y.qq.com/n/ryqq/songDetail/{id}"),
            "wy" => format!("https://music.163.com/song?id={id}"),
            "kg" => format!("https://www.kugou.com/song/#hash={id}"),
            // Migu v5 redirects legacy per-song links to its home page.
            "mg" => {
                let title = self.title.trim();
                if title.is_empty() || title.len() > 512 || title.chars().any(char::is_control) {
                    return None;
                }
                format!(
                    "https://music.migu.cn/v5/#/playlist?search={}&playlistType=ordinary",
                    urlencoding::encode(title)
                )
            }
            _ => return None,
        })
    }

    pub fn unique_key(&self) -> String {
        format!("{}:{}", self.platform.cache_prefix(), self.id)
    }

    pub fn format_duration(&self) -> String {
        if self.duration_secs == 0 {
            return "--:--".to_string();
        }
        format!(
            "{:02}:{:02}",
            self.duration_secs / 60,
            self.duration_secs % 60
        )
    }

    pub fn cache_stem(&self) -> String {
        let safe_id: String = self
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        format!("{}_{}", self.platform.cache_prefix(), safe_id)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub songs: Vec<Song>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemotePlaylistSummary {
    pub id: String,
    pub name: String,
    pub track_count: u64,
    pub subscribed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccountState {
    pub uid: u64,
    pub nickname: String,
    pub cookie: String,
}

#[derive(Clone, Debug)]
pub struct LyricLine {
    pub time_secs: f64,
    pub text: String,
    pub translation: String,
}

#[derive(Clone, Debug)]
pub struct ResolvedAudio {
    pub downloadable: bool,
    pub url: String,
    pub via: String,
    pub format: String,
}

fn default_true() -> bool {
    true
}

fn default_lyric_size() -> f32 {
    24.0
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub appearance: crate::appearance::Appearance,
    pub color: [u8; 3],
    pub sub_color: [u8; 3],
    pub sub_size: f32,
    pub translate: bool,
    pub cache_gb: u32,
    pub eq: crate::eq::Settings,
    pub quality: Quality,
    pub download_quality: Quality,
    pub download_dir: Option<std::path::PathBuf>,
    pub volume: f32,
    pub dark_mode: bool,
    pub play_mode: PlayMode,
    #[serde(default)]
    pub language: Lang,
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    pub auto_update_check: bool,
    pub last_update_alert: String,
    #[serde(default)]
    pub show_floating_lyrics: bool,
    #[serde(default = "default_lyric_size")]
    pub floating_lyrics_size: f32,
    #[serde(default)]
    pub floating_lyrics_locked: bool,
    #[serde(default = "default_true")]
    pub global_hotkeys: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            appearance: Default::default(),
            color: [125, 184, 255],
            sub_color: [238, 243, 252],
            sub_size: 18.,
            translate: true,
            cache_gb: 0,
            eq: Default::default(),
            quality: Quality::Q320k,
            download_quality: Quality::Q320k,
            download_dir: None,
            volume: 0.75,
            dark_mode: false,
            play_mode: PlayMode::ListLoop,
            language: Lang::Zh,
            close_to_tray: true,
            auto_update_check: true,
            last_update_alert: String::new(),
            show_floating_lyrics: false,
            floating_lyrics_size: 24.0,
            floating_lyrics_locked: false,
            global_hotkeys: true,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SavedData {
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub favorites: Vec<Song>,
    #[serde(default)]
    pub history: Vec<Song>,
    #[serde(default)]
    pub playlists: Vec<Playlist>,
    #[serde(default)]
    pub favorite_playlists: Vec<Playlist>,
    #[serde(default)]
    pub account: Option<AccountState>,
}

#[test]
fn legacy_settings() {
    let mut data = serde_json::to_value(Settings::default()).unwrap();
    for field in [
        "auto_update_check",
        "last_update_alert",
        "eq",
        "cache_gb",
        "download_dir",
        "download_quality",
        "color",
        "sub_size",
        "sub_color",
        "translate",
    ] {
        data.as_object_mut().unwrap().remove(field);
    }
    data["floating_lyrics_size"] = serde_json::json!(22.);
    let old: Settings = serde_json::from_value(data).unwrap();
    assert_eq!(old.floating_lyrics_size, 22.);
    assert!(old.auto_update_check && old.last_update_alert.is_empty());
    assert_eq!(old.cache_gb, 0);
    assert_eq!(old.download_quality, Quality::Q320k);
    assert!(old.download_dir.is_none());
    assert!(!old.eq.enabled);
}

impl SavedData {
    pub fn collect_playlist(&mut self, pl: &Playlist) -> bool {
        if self.favorite_playlists.iter().any(|p| p.id == pl.id) {
            return false;
        }
        self.favorite_playlists.insert(0, pl.clone());
        true
    }
}
#[test]
fn collection_is_independent() {
    let mut db:SavedData=serde_json::from_str(r#"{"favorites":[{"id":"one","title":"one","platform":"QQ","artist":"a","album":"","duration_secs":5}],"playlists":[{"id":"2","name":"test","songs":[]}]}"#).unwrap();
    let mut first = db.playlists[0].clone();
    first.songs = db.favorites.clone();
    db.playlists[0] = first.clone();
    assert!(db.collect_playlist(&first));
    assert!(!db.collect_playlist(&first));
    db.playlists.clear();
    let mut db: SavedData = serde_json::from_str(&serde_json::to_string(&db).unwrap()).unwrap();
    assert_eq!(db.favorite_playlists[0].songs.len(), 1);
    db.favorite_playlists.clear();
    assert_eq!(db.favorites.len(), 1);
}

#[cfg(test)]
mod official_tests {
    use super::*;
    #[test]
    fn provider_urls_only_use_known_sites_and_safe_components() {
        let mut s = Song {
            platform: Platform::QQ,
            id: "001ABC".into(),
            title: "A & B#1".into(),
            artist: "X".into(),
            album: String::new(),
            duration_secs: 180,
            kugou: None,
            cover_url: None,
        };
        for (p, id, domain) in [
            (Platform::Kuwo, "123", "www.kuwo.cn"),
            (Platform::QQ, "001ABC", "y.qq.com"),
            (Platform::Netease, "345", "music.163.com"),
            (
                Platform::Kugou,
                "0123456789ABCDEF0123456789ABCDEF",
                "www.kugou.com",
            ),
            (Platform::Migu, "000AB456", "music.migu.cn"),
        ] {
            s.platform = p;
            s.id = id.into();
            let url = s.official_url().unwrap();
            assert!(url.starts_with(&format!("https://{domain}/")));
            if p == Platform::Migu {
                assert!(url.contains("A%20%26%20B%231"));
            } else {
                assert!(url.contains(id));
            }
            for bad in [
                "../test",
                "test/",
                "/evil",
                "xx?session=1",
                "id#x",
                "",
                "https://example.invalid",
                "a\nb",
            ] {
                s.id = bad.into();
                assert!(s.official_url().is_none());
            }
        }
        for p in [Platform::Open, Platform::Local] {
            s.platform = p;
            s.id = "123".into();
            assert!(s.official_url().is_none());
        }
    }
}
