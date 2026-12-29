//! Keynata Commons publishes generated instrumentals under CC0.
//! https://carf-coder.github.io/keynata-commons/#license
use super::*;
use crate::model::Platform;
use std::sync::{Arc, Condvar, LazyLock};

const NAME: &str = "Keynata Commons";
const INDEX: &str = "https://carf-coder.github.io/keynata-commons/release/index.json";
const BASE: &str = "https://carf-coder.github.io/keynata-commons/release/tracks/";
const TTL: Duration = Duration::from_secs(6 * 3600);

// The catalogue has no song titles. Pair each category with its unique seed
// and keep the generated title stable across languages and catalogue updates.
const STYLES: &[(&str, &str, &str)] = &[
    (
        "classical_duo",
        "古典弦乐二重奏",
        "古典 弦乐 二重奏 小提琴 大提琴 classical strings duo violin cello",
    ),
    (
        "classical_quartet",
        "古典弦乐四重奏",
        "古典 弦乐 四重奏 小提琴 中提琴 大提琴 classical strings quartet violin viola cello",
    ),
    (
        "classical_piano",
        "古典钢琴",
        "古典 钢琴 钢琴曲 classical piano",
    ),
    (
        "jpop_3piece",
        "日系流行三重奏",
        "日系流行 三重奏 jpop 3piece",
    ),
    ("rock_intense", "强劲摇滚", "摇滚 rock intense"),
    ("rock_standard", "经典摇滚", "摇滚 rock standard"),
];
const GENERAL: &str = "keynata 器乐 纯音乐 instrumental instrumentals";

struct Track {
    song: Song,
    recording: Recording,
    aliases: &'static str,
}

fn track(row: &Value) -> Option<Track> {
    let id = row["track_id"].as_str()?;
    let &(category, label, aliases) = STYLES
        .iter()
        .find(|&&(code, _, _)| row["category"] == code)?;
    let seed = row["seed"].as_u64()?;
    let duration_secs = seconds(&row["duration_seconds"])?;
    // An allowlisted lowercase category and a decimal seed bind both path
    // segments. Do not fall back to karaoke mixes, guides or arbitrary URLs.
    if row["screening_passed"] != true
        || id != format!("{category}_{seed}")
        || duration_secs > 24 * 3600
    {
        return None;
    }
    let file = format!("{id}.mp3");
    if !row["files"]
        .as_array()?
        .iter()
        .any(|f| f.as_str() == Some(file.as_str()))
    {
        return None;
    }
    let url = Url::parse(&format!("{BASE}{id}/{file}")).ok()?;
    trusted(&url).then(|| Track {
        song: Song {
            platform: Platform::Open,
            id: format!("key-{id}"),
            title: format!("{label} #{seed}"),
            artist: NAME.into(),
            album: NAME.into(),
            duration_secs,
            kugou: None,
            cover_url: None,
        },
        recording: Recording { url, origin: None },
        aliases,
    })
}

type Catalogue = Arc<[Track]>;

fn parse(data: &Value) -> Result<Catalogue, ()> {
    if data["license"]["generated_content"] != "CC0-1.0"
        || data["license"]["url"] != "https://creativecommons.org/publicdomain/zero/1.0/"
    {
        return Err(());
    }
    let rows = data["tracks"].as_array().ok_or(())?;
    let tracks: Catalogue = rows.iter().filter_map(track).collect();
    let mut ids = std::collections::HashSet::new();
    if tracks.is_empty() || !tracks.iter().all(|t| ids.insert(&t.song.id)) {
        return Err(());
    }
    Ok(tracks)
}

#[derive(Default)]
enum State {
    #[default]
    Empty,
    Loading,
    Ready(Instant, Catalogue),
}

#[derive(Default)]
struct Directory {
    state: Mutex<State>,
    ready: Condvar,
}

impl Directory {
    // A search and a playback lookup can share one cold request. Each waiter
    // keeps its own deadline. A failed refresh leaves no stale license data.
    fn get(
        &self,
        end: Instant,
        load: impl FnOnce() -> Result<Catalogue, ()>,
    ) -> Result<Catalogue, ()> {
        let mut state = self.state.lock().map_err(|_| ())?;
        let now = Instant::now();
        let remaining = end.checked_duration_since(now).ok_or(())?;
        match &*state {
            State::Ready(at, items) if now.saturating_duration_since(*at) < TTL => {
                return Ok(items.clone());
            }
            State::Loading => {
                let (state, _) = self
                    .ready
                    .wait_timeout_while(state, remaining, |s| matches!(s, State::Loading))
                    .map_err(|_| ())?;
                return match &*state {
                    State::Ready(_, items) if Instant::now() < end => Ok(items.clone()),
                    _ => Err(()),
                };
            }
            _ => (),
        }
        *state = State::Loading;
        drop(state);
        // Always release joined callers, even if a worker fails unexpectedly.
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(load)).unwrap_or(Err(()));
        *self.state.lock().map_err(|_| ())? = match &result {
            Ok(items) => State::Ready(Instant::now(), items.clone()),
            Err(()) => State::Empty,
        };
        self.ready.notify_all();
        result
    }
}

fn catalogue(c: &Client, end: Instant) -> Result<Catalogue, ()> {
    static CACHE: LazyLock<Directory> = LazyLock::new(Directory::default);
    CACHE.get(end, || parse(&json(c.get(INDEX), end).ok_or(())?))
}

fn relevant(text: &str) -> bool {
    let mentions = |word: &str| {
        if word.is_ascii() {
            text.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|part| part == word)
        } else {
            text.contains(word)
        }
    };
    GENERAL.split_whitespace().any(mentions)
        || STYLES
            .iter()
            .any(|(_, _, aliases)| aliases.split_whitespace().any(mentions))
}

fn matches_query(track: &Track, text: &str) -> bool {
    text.split([' ', '#', '_', '-', '\t'])
        .filter(|word| !word.is_empty())
        .all(|word| {
            word == "commons"
                || GENERAL.split_whitespace().any(|w| w == word)
                || track.aliases.split_whitespace().any(|w| w == word)
                || track.song.title.contains(word)
        })
}

pub(super) fn search(c: &Client, text: &str, end: Instant, limit: usize) -> Result<Vec<Song>, ()> {
    let text = text.trim().to_ascii_lowercase();
    if limit == 0 || !relevant(&text) {
        return Ok(Vec::new());
    }
    Ok(catalogue(c, end)?
        .iter()
        .filter(|t| matches_query(t, &text))
        .take(limit.min(20))
        .map(|t| t.song.clone())
        .collect())
}

fn selector(s: &Song) -> Option<String> {
    if s.platform == Platform::Local
        || !s.artist.trim().eq_ignore_ascii_case(NAME)
        || s.duration_secs == 0
    {
        return None;
    }
    let (label, number) = s.title.trim().split_once(" #")?;
    let (category, _, _) = STYLES.iter().find(|(_, name, _)| *name == label)?;
    let seed = number.parse::<u64>().ok()?;
    let key = format!("key-{category}_{seed}");
    if number != seed.to_string()
        || (s.platform == Platform::Open && (s.album != NAME || s.id != key))
    {
        return None;
    }
    Some(key)
}

pub(super) fn lookup(
    c: &Client,
    s: &Song,
    end: Instant,
    flac_only: bool,
) -> Result<Option<Recording>, ()> {
    if flac_only {
        return Ok(None);
    }
    let Some(id) = selector(s) else {
        return Ok(None);
    };
    Ok(find(catalogue(c, end)?.as_ref(), &id, s.duration_secs))
}

fn find(items: &[Track], id: &str, duration: u64) -> Option<Recording> {
    items
        .iter()
        .find(|t| t.song.id == id && t.song.duration_secs == duration)
        .map(|t| t.recording.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn example() -> Value {
        json!({
            "license":{"generated_content":"CC0-1.0","url":"https://creativecommons.org/publicdomain/zero/1.0/"},
            "tracks":[
                {"track_id":"classical_duo_21", "category":"classical_duo", "seed":21,
                 "screening_passed":true, "files":["classical_duo_21.mid", "classical_duo_21.mp3"], "duration_seconds":46.8},
                {"track_id":"classical_piano_41", "category":"classical_piano", "seed":41,
                 "screening_passed":true, "files":["classical_piano_41.mp3"], "duration_seconds":98.1}
            ]
        })
    }

    #[test]
    fn rejects_unknown_rights_ambiguous_ids_and_alternate_mixes() {
        for (path, replacement) in [
            ("/license/generated_content", json!("CC BY")),
            (
                "/license/url",
                json!("https://creativecommons.org/publicdomain/mark/1.0/"),
            ),
            ("/tracks/0/track_id", json!("classical_duo_2/1")),
            ("/tracks/0/category", json!("Classical_Duo")),
            ("/tracks/0/seed", json!(13)),
            ("/tracks/0/files/1", json!("classical_duo_21_guide.mp3")),
            ("/tracks/0/files/1", json!("../classical_duo_21.mp3")),
            ("/tracks/0/screening_passed", json!(false)),
            ("/tracks/0/duration_seconds", json!(0)),
        ] {
            let mut data = example();
            data["tracks"].as_array_mut().unwrap().truncate(1);
            *data.pointer_mut(path).unwrap() = replacement;
            assert!(parse(&data).is_err(), "{path}");
        }
        let mut data = example();
        data["tracks"][1] = data["tracks"][0].clone();
        assert!(parse(&data).is_err());
    }

    #[test]
    fn bilingual_queries_and_exact_recording_identity() {
        let items = parse(&example()).unwrap();
        for term in ["keynata commons", "器乐", "古典", "instrumental"] {
            assert!(relevant(term) && items.iter().all(|t| matches_query(t, term)));
        }
        for (term, idx) in [
            ("小提琴", 0),
            ("violin", 0),
            ("钢琴", 1),
            ("piano", 1),
            ("古典钢琴 #41", 1),
        ] {
            assert!(relevant(term) && matches_query(&items[idx], term));
            assert!(!matches_query(&items[1 - idx], term));
        }
        let mut s = items[0].song.clone();
        assert_eq!(s.id, "key-classical_duo_21");
        assert_eq!(s.duration_secs, 47);
        let id = selector(&s).unwrap();
        let recording = find(&items, &id, s.duration_secs).unwrap();
        assert_eq!(
            recording.url.as_str(),
            format!("{BASE}classical_duo_21/classical_duo_21.mp3")
        );
        assert!(recording.origin.is_none());
        assert!(find(&items, &id, s.duration_secs + 1).is_none());
        s.id = "key-classical_duo_22".into();
        assert!(selector(&s).is_none());
        s.platform = Platform::QQ;
        assert_eq!(selector(&s), Some(id));
        s.title = "古典弦乐二重奏".into();
        assert!(selector(&s).is_none());
    }

    #[test]
    fn unrelated_queries_songs_and_flac_never_need_the_directory() {
        let c = client().unwrap();
        let end = Instant::now();
        for text in ["", "月光", "rocket", "pianoman", "music", "commons"] {
            assert!(search(&c, text, end, 10).unwrap().is_empty());
        }
        let mut song = parse(&example()).unwrap()[0].song.clone();
        assert!(lookup(&c, &song, end, true).unwrap().is_none());
        song.platform = Platform::Local;
        assert!(lookup(&c, &song, end, false).unwrap().is_none());
        song.platform = Platform::QQ;
        song.artist = "Another artist".into();
        assert!(lookup(&c, &song, end, false).unwrap().is_none());
    }

    #[test]
    fn only_success_is_cached_and_the_deadline_does_not_slide() {
        let directory = Directory::default();
        let end = Instant::now() + Duration::from_secs(3);
        assert!(directory.get(end, || Err(())).is_err());
        let first = directory
            .get(end, || {
                assert!(directory.state.try_lock().is_ok());
                parse(&example())
            })
            .unwrap();
        let second = directory.get(end, || Err(())).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        *directory.state.lock().unwrap() = State::Ready(Instant::now() - TTL, first);
        assert!(directory.get(end, || Err(())).is_err());
    }

    #[test]
    #[ignore = "Keynata Commons index metadata only"]
    fn keynata_live_metadata() {
        let c = client().unwrap();
        let end = Instant::now() + Duration::from_secs(6);
        let songs = search(&c, "Keynata piano", end, 4).unwrap();
        assert!(!songs.is_empty());
        assert!(lookup(&c, &songs[0], end, false)
            .unwrap()
            .unwrap()
            .origin
            .is_none());
    }
}
