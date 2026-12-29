//! National Jukebox. The offline index contains only facts from the Library of
//! Congress pre-1923 dataset. Regenerate using tools/index-jukebox.py.
use super::*;
use crate::model::Platform;
use std::sync::LazyLock;

const HOST: &str = "data.labs.loc.gov";
struct Entry {
    id: u64,
    year: u16,
    title: &'static str,
    artist: &'static str,
    size: u64,
    text: String,
    normalized_title: String,
}

impl Entry {
    fn parse(row: &'static str) -> Option<Self> {
        let mut parts = row.split('\t');
        let id = parts.next()?.parse().ok()?;
        let year = parts.next()?.parse().ok()?;
        let title = parts.next()?;
        let artist = parts.next()?;
        let size = parts.next()?.parse().ok()?;
        if id == 0
            || !(1800..=1922).contains(&year)
            || !(1..=MAX).contains(&size)
            || title.is_empty()
            || artist.is_empty()
            || parts.next().is_some()
        {
            return None;
        }
        Some(Self {
            id,
            year,
            title,
            artist,
            size,
            text: format!("{title} {artist} {year}").to_lowercase(),
            normalized_title: super::super::normalized(title),
        })
    }
    fn song(&self) -> Song {
        Song {
            platform: Platform::Open,
            id: format!("loc-{}", self.id),
            title: self.title.into(),
            artist: self.artist.into(),
            album: format!("National Jukebox · {}", self.year),
            duration_secs: 0,
            kugou: None,
            cover_url: None,
        }
    }
    fn url(&self) -> Url {
        Url::parse(&format!(
            "https://{HOST}/jukebox/audio/jukebox-{}_1.mp3",
            self.id
        ))
        .expect("fixed host and numeric id")
    }
}
static INDEX: LazyLock<Vec<Entry>> = LazyLock::new(|| {
    include_str!("jukebox.tsv")
        .lines()
        .filter_map(Entry::parse)
        .collect()
});

pub(super) fn search(query: &str, limit: usize) -> Vec<Song> {
    let text = query.to_lowercase();
    let terms: Vec<_> = text.split_whitespace().collect();
    if terms.is_empty() || limit == 0 {
        return vec![];
    }
    let mut hits: Vec<_> = INDEX
        .iter()
        .filter(|e| terms.iter().all(|t| e.text.contains(t)))
        .collect();
    let title = super::super::normalized(query);
    hits.sort_by_key(|e| {
        (
            e.normalized_title != title,
            !e.text.starts_with(text.trim()),
        )
    });
    hits.into_iter().take(limit).map(Entry::song).collect()
}

fn entry(s: &Song) -> Option<&'static Entry> {
    match s.platform {
        Platform::Local => None,
        Platform::Open => {
            let id = s.id.strip_prefix("loc-")?.parse::<u64>().ok()?;
            let idx = INDEX.binary_search_by_key(&id, |e| e.id).ok()?;
            let e = &INDEX[idx];
            let original = e.song();
            (s.id == original.id
                && s.title == original.title
                && s.artist == original.artist
                && s.album == original.album)
                .then_some(e)
        }
        _ if s.duration_secs > 0 => {
            // There is no duration field in this catalogue. Match only a unique
            // title/performer pair, then check duration after the whole file arrives.
            let title = super::super::normalized(&s.title);
            let artists = super::super::singers(&s.artist);
            if artists.is_empty() || title.is_empty() {
                return None;
            }
            let mut matches = INDEX.iter().filter(|e| {
                e.normalized_title == title && super::super::singers(e.artist) == artists
            });
            let first = matches.next()?;
            matches.next().is_none().then_some(first)
        }
        _ => None,
    }
}
pub(super) fn lookup(
    _: &Client,
    s: &Song,
    end: Instant,
    flac_only: bool,
) -> Result<Option<Recording>, ()> {
    if Instant::now() >= end {
        return Err(());
    }
    if flac_only {
        return Ok(None);
    }
    Ok(entry(s).map(|e| Recording {
        url: e.url(),
        origin: None,
    }))
}
pub(super) fn size(s: &Song, url: &Url) -> Option<u64> {
    entry(s).filter(|e| e.url() == *url).map(|e| e.size)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn index_is_valid_sorted_and_has_no_audio() {
        assert!(INDEX.len() > 5000);
        assert_eq!(INDEX.len(), include_str!("jukebox.tsv").lines().count());
        assert!(INDEX.windows(2).all(|pair| pair[0].id < pair[1].id));
        assert!(Entry::parse("1\t1923\tTitle\tSinger\t800").is_none());
        assert!(Entry::parse("../evil\t1922\tTitle\tSinger\t800").is_none());
    }
    #[test]
    fn local_search_and_original_identity() {
        let mut song = search("waiting smith", 20)
            .into_iter()
            .find(|s| s.id == "loc-33811")
            .unwrap();
        let e = entry(&song).unwrap();
        assert!(trusted(&e.url()));
        assert_eq!(size(&song, &e.url()), Some(3341636));
        assert!(size(
            &song,
            &Url::parse("https://data.labs.loc.gov/jukebox/audio/other.mp3").unwrap()
        )
        .is_none());
        let c = client().unwrap();
        assert!(
            lookup(&c, &song, Instant::now() + Duration::from_secs(1), true)
                .unwrap()
                .is_none()
        );
        song.id = "loc-33812".into();
        assert!(entry(&song).is_none());
        song.platform = Platform::QQ;
        assert!(entry(&song).is_none());
        song.duration_secs = 210;
        assert_eq!(entry(&song).unwrap().id, 33811);
        song.artist.push_str(" (Live)");
        assert!(entry(&song).is_none());
    }
}
