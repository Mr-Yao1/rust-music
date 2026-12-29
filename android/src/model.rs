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
}

impl Platform {
    pub fn short(&self) -> &'static str {
        match self {
            Platform::Local => "本地",
            Platform::Kuwo => "S1",
            Platform::QQ => "S2",
            Platform::Netease => "S3",
            Platform::Open => "公开",
        }
    }

    pub fn cache_prefix(&self) -> &'static str {
        match self {
            Platform::Local => "LC",
            Platform::Kuwo => "KW",
            Platform::QQ => "QQ",
            Platform::Netease => "WY",
            Platform::Open => "OA",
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
            (SearchFilter::All, Lang::En) => "General",
            (SearchFilter::Kuwo, Lang::En) => "Src 1",
            (SearchFilter::QQ, Lang::En) => "Src 2",
            (SearchFilter::Netease, Lang::En) => "Src 3",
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
pub struct Song {
    pub platform: Platform,
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: u64,
    #[serde(default)]
    pub cover_url: Option<String>,
}

impl Song {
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
    pub url: String,
    pub via: String,
    pub format: String,
}
