use anyhow::{Result, anyhow};
use futures_util::StreamExt;

use crate::model::Track;
use crate::spotify::Wanted;
use crate::yt::Yt;

const PARALLEL: usize = 4;
const GIVE_UP_AFTER: usize = 8;

const VERSIONS: [&str; 9] = [
    "live",
    "remix",
    "acoustic",
    "instrumental",
    "karaoke",
    "cover",
    "sped",
    "slowed",
    "demo",
];

fn fold(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' | 'ě' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' => 'i',
        'ñ' | 'ń' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' => 'u',
        'ý' | 'ÿ' => 'y',
        'š' | 'ś' => 's',
        'ž' | 'ź' | 'ż' => 'z',
        c => c,
    }
}

fn key(s: &str) -> String {
    s.to_lowercase()
        .replace('&', "and")
        .chars()
        .map(fold)
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn base(title: &str) -> String {
    let mut out = String::new();
    let mut depth = 0u32;
    for c in title.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let out = out.split(" - ").next().unwrap_or_default();
    let lower = out.to_lowercase();
    let cut = [" feat. ", " feat ", " ft. "]
        .iter()
        .filter_map(|m| lower.find(m))
        .min();
    let k = match cut {
        Some(i) => key(&lower[..i]),
        None => key(out),
    };
    if k.is_empty() { key(title) } else { k }
}

fn versions(title: &str) -> Vec<&'static str> {
    let lower = title.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).collect();
    let main = lower.split(['(', '[']).next().unwrap_or_default();
    let extra = match main.split_once(" - ") {
        Some((name, _)) => &lower[name.len()..],
        None => &lower[main.len()..],
    };
    VERSIONS
        .into_iter()
        .filter(|v| words.contains(v))
        .filter(|v| extra.split(|c: char| !c.is_alphanumeric()).any(|w| w == *v))
        .collect()
}

pub fn score(want: &Wanted, got: &Track) -> Option<i32> {
    let name = match got.title.split_once(" - ") {
        Some((a, rest)) if want.artists.iter().any(|w| key(w) == key(a)) => rest,
        _ => &got.title,
    };
    let (w, g) = (base(&want.title), base(name));
    let exact = w == g;
    let loose = !exact
        && w.chars().count().min(g.chars().count()) >= 4
        && (w.contains(&g) || g.contains(&w));
    if w.is_empty() || !(exact || loose) {
        return None;
    }
    let artists: Vec<String> = got.artists.iter().map(|a| key(&a.name)).collect();
    let title = key(&got.title);
    let mut shared = 0;
    for a in want.artists.iter().map(|a| key(a)) {
        if a.is_empty() {
            continue;
        }
        let hit = artists.iter().any(|b| {
            *b == a || (a.len().min(b.len()) >= 4 && (b.contains(&a) || a.contains(b.as_str())))
        });
        if hit || (a.len() >= 4 && title.contains(&a)) {
            shared += 1;
        }
    }
    let diff =
        (want.duration > 0 && got.duration > 0).then(|| want.duration.abs_diff(got.duration));
    if shared == 0 && !(exact && diff.is_some_and(|d| d <= 2)) {
        return None;
    }
    let mut s = if exact { 60 } else { 35 };
    s += (shared * 20).min(40);
    s += match diff {
        Some(0..=3) => 30,
        Some(4..=10) => 15,
        Some(11..=30) => 0,
        Some(_) => -30,
        None => 0,
    };
    if versions(&want.title) != versions(&got.title) {
        s -= 40;
    }
    if !want.album.is_empty()
        && got
            .album
            .as_ref()
            .is_some_and(|a| key(&a.1) == key(&want.album))
    {
        s += 10;
    }
    (s >= 50).then_some(s)
}

pub fn best<'a>(want: &Wanted, found: &'a [Track]) -> Option<(&'a Track, i32)> {
    let mut best: Option<(&Track, i32)> = None;
    for t in found {
        if let Some(s) = score(want, t)
            && best.is_none_or(|b| s > b.1)
        {
            best = Some((t, s));
        }
    }
    best
}

async fn find(yt: &Yt, want: &Wanted) -> Result<Option<Track>> {
    let artist = want.artists.first().map(String::as_str).unwrap_or_default();
    let query = format!("{artist} {}", want.title);
    let songs = match yt.search_songs(&query).await {
        Ok(s) => s,
        Err(_) => {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            yt.search_songs(&query).await?
        }
    };
    let found = best(want, &songs);
    if let Some((t, s)) = found
        && s >= 90
    {
        return Ok(Some(t.clone()));
    }
    let videos = yt.search_videos(&query).await.unwrap_or_default();
    Ok(match (found, best(want, &videos)) {
        (Some((t, a)), Some((v, b))) => Some(if b > a + 20 { v } else { t }.clone()),
        (a, b) => a.or(b).map(|x| x.0.clone()),
    })
}

#[derive(Debug, Default)]
pub struct Matched {
    pub tracks: Vec<Track>,
    pub missing: Vec<Wanted>,
}

pub async fn match_all(
    yt: &Yt,
    wanted: Vec<Wanted>,
    mut progress: impl FnMut(usize),
) -> Result<Matched> {
    let mut results = futures_util::stream::iter(wanted)
        .map(|w| async move {
            let r = find(yt, &w).await;
            (w, r)
        })
        .buffered(PARALLEL);
    let mut out = Matched::default();
    let (mut done, mut errors) = (0, 0);
    while let Some((w, r)) = results.next().await {
        match r {
            Ok(found) => {
                errors = 0;
                match found {
                    Some(t) => out.tracks.push(t),
                    None => out.missing.push(w),
                }
            }
            Err(e) => {
                errors += 1;
                if errors >= GIVE_UP_AFTER {
                    return Err(anyhow!("YouTube Music stopped answering: {e}"));
                }
                out.missing.push(w);
            }
        }
        done += 1;
        progress(done);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Artist;

    fn want(title: &str, artist: &str, duration: u32) -> Wanted {
        Wanted {
            title: title.into(),
            artists: vec![artist.into()],
            album: String::new(),
            duration,
        }
    }

    fn got(id: &str, title: &str, artist: &str, duration: u32) -> Track {
        Track {
            id: id.into(),
            title: title.into(),
            artists: vec![Artist {
                id: None,
                name: artist.into(),
            }],
            duration,
            ..Default::default()
        }
    }

    fn pick(w: &Wanted, v: &[Track]) -> Option<String> {
        best(w, v).map(|b| b.0.id.clone())
    }

    #[test]
    fn prefers_the_same_recording() {
        let w = want("Halo", "Beyoncé", 261);
        let v = [
            got("live", "Halo (Live)", "Beyonce", 262),
            got("studio", "Halo", "Beyonce", 261),
        ];
        assert_eq!(pick(&w, &v).as_deref(), Some("studio"));
        let w = want("Halo - Live", "Beyoncé", 262);
        assert_eq!(pick(&w, &v).as_deref(), Some("live"));
    }

    #[test]
    fn ignores_extra_title_text() {
        let w = want("Dreams - 2004 Remaster", "Fleetwood Mac", 257);
        assert!(score(&w, &got("a", "Dreams", "Fleetwood Mac", 258)).is_some());
        let w = want("Stay (feat. Mikky Ekko)", "Rihanna", 240);
        assert!(score(&w, &got("a", "Stay", "Rihanna", 241)).is_some());
        let w = want("Live and Let Die", "Wings", 190);
        assert_eq!(versions(&w.title), Vec::<&str>::new());
    }

    #[test]
    fn rejects_other_songs() {
        let w = want("Home", "Edith Whiskers", 200);
        assert_eq!(score(&w, &got("a", "Home", "Someone Else", 240)), None);
        assert_eq!(score(&w, &got("a", "Homecoming", "Kanye West", 200)), None);
        assert_eq!(score(&w, &got("a", "Away", "Edith Whiskers", 200)), None);
        assert_eq!(pick(&w, &[]), None);
    }

    #[test]
    fn allows_a_renamed_artist_when_title_and_length_agree() {
        let w = want("夜に駆ける", "YOASOBI", 261);
        assert!(score(&w, &got("a", "夜に駆ける", "ヨアソビ", 261)).is_some());
    }

    #[test]
    fn finds_the_artist_in_a_video_title() {
        let w = want("Song Name", "Some Band", 200);
        assert!(score(&w, &got("a", "Some Band - Song Name", "uploader", 204)).is_some());
        assert!(score(&w, &got("a", "Other Band - Song Name", "uploader", 204)).is_none());
        assert!(score(&w, &got("a", "Song Name (Some Band)", "uploader", 204)).is_some());
    }
}
