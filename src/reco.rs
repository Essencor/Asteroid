use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::library::Library;
use crate::model::Track;
use crate::yt::Yt;

pub struct Profile {
    pub artist: HashMap<String, f32>,
    pub names: HashMap<String, String>,
    pub track: HashMap<String, f32>,
    pub last_played: HashMap<String, i64>,
    pub skips: HashMap<String, u32>,
    pub liked: HashSet<String>,
    pub known: HashMap<String, Track>,
    pub co: HashMap<(String, String), f32>,
    pub plays: usize,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Mix {
    pub title: String,
    pub subtitle: String,
    pub cover: String,
    pub tracks: Vec<Track>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct ForYou {
    pub day: i64,
    pub plays: usize,
    pub mixes: Vec<Mix>,
    pub discover: Vec<Track>,
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn today() -> i64 {
    (now() + local_offset()) / 86400
}

fn local_offset() -> i64 {
    local_clock().1
}

#[cfg(unix)]
pub fn local_clock() -> (i32, i64) {
    let t = now() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    (tm.tm_hour, tm.tm_gmtoff)
}

#[cfg(windows)]
pub fn local_clock() -> (i32, i64) {
    let t = now() as libc::time_t;
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    let mut utc: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_s(&mut local, &t);
        libc::gmtime_s(&mut utc, &t);
    }
    (local.tm_hour, tm_secs(&local) - tm_secs(&utc))
}

#[cfg(windows)]
fn tm_secs(tm: &libc::tm) -> i64 {
    let y = tm.tm_year as i64 + 1900 - i64::from(tm.tm_mon < 2);
    let m = (tm.tm_mon as i64 + 10) % 12;
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + tm.tm_mday as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    days * 86400 + tm.tm_hour as i64 * 3600 + tm.tm_min as i64 * 60 + tm.tm_sec as i64
}

pub fn artist_key(t: &Track) -> Vec<(String, String)> {
    t.artists
        .iter()
        .filter(|a| !a.name.is_empty())
        .map(|a| {
            (
                a.name
                    .to_lowercase()
                    .replace("the ", "")
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .collect::<String>(),
                a.name.clone(),
            )
        })
        .collect()
}

pub fn primary(t: &Track) -> Option<String> {
    artist_key(t).into_iter().next().map(|x| x.0)
}

pub fn song_key(t: &Track) -> String {
    let mut title = t.title.to_lowercase();
    for (open, close) in [('(', ')'), ('[', ']')] {
        while let (Some(a), Some(b)) = (title.find(open), title.find(close)) {
            if b <= a {
                break;
            }
            title.replace_range(a..=b, "");
        }
    }
    if let Some(i) = title.find(" - ") {
        title.truncate(i);
    }
    let title: String = title.chars().filter(|c| c.is_alphanumeric()).collect();
    let artist = t
        .artists
        .first()
        .map(|a| a.name.to_lowercase())
        .unwrap_or_default();
    format!("{title}|{artist}")
}

impl Profile {
    pub fn build(lib: &Library) -> Profile {
        let t0 = now();
        let hist = lib.history_events(120);
        let likes = lib.like_events();
        let skips_ev = lib.skip_events(90);
        let mut ids: Vec<String> = hist
            .iter()
            .map(|x| x.0.clone())
            .chain(likes.iter().map(|x| x.0.clone()))
            .collect();
        ids.sort();
        ids.dedup();
        let known: HashMap<String, Track> = lib
            .tracks_by_ids(&ids)
            .into_iter()
            .map(|t| (t.id.clone(), t))
            .collect();
        let mut p = Profile {
            artist: HashMap::new(),
            names: HashMap::new(),
            track: HashMap::new(),
            last_played: HashMap::new(),
            skips: HashMap::new(),
            liked: likes.iter().map(|x| x.0.clone()).collect(),
            known,
            co: HashMap::new(),
            plays: hist.len(),
        };
        let decay = |ts: i64| 0.5f32.powf(((t0 - ts).max(0) as f32 / 86400.0) / 21.0);
        for (id, ts) in &hist {
            let w = decay(*ts);
            *p.track.entry(id.clone()).or_default() += w;
            p.last_played.insert(id.clone(), *ts);
            p.bump_artists(id, w);
        }
        for (id, _) in &likes {
            *p.track.entry(id.clone()).or_default() += 3.0;
            p.bump_artists(id, 2.0);
        }
        for (id, ts) in &skips_ev {
            *p.skips.entry(id.clone()).or_default() += 1;
            let w = 0.5 + 0.5 * decay(*ts);
            *p.track.entry(id.clone()).or_default() -= 1.5 * w;
            p.bump_artists(id, -0.4 * w);
        }
        let mut session: Vec<String> = Vec::new();
        let mut last = 0i64;
        let mut sessions = Vec::new();
        for (id, ts) in &hist {
            if ts - last > 1800 && !session.is_empty() {
                sessions.push(std::mem::take(&mut session));
            }
            last = *ts;
            if let Some(a) = p.known.get(id).and_then(primary)
                && !session.contains(&a)
            {
                session.push(a);
            }
        }
        sessions.push(session);
        for s in sessions {
            let w = 1.0 / (s.len().max(2) as f32 - 1.0).sqrt();
            for i in 0..s.len() {
                for j in (i + 1)..s.len() {
                    let (a, b) = if s[i] < s[j] {
                        (&s[i], &s[j])
                    } else {
                        (&s[j], &s[i])
                    };
                    *p.co.entry((a.clone(), b.clone())).or_default() += w;
                }
            }
        }
        p
    }

    fn bump_artists(&mut self, id: &str, w: f32) {
        let Some(t) = self.known.get(id) else { return };
        for (i, (k, name)) in artist_key(t).into_iter().enumerate() {
            *self.artist.entry(k.clone()).or_default() += if i == 0 { w } else { w * 0.4 };
            self.names.entry(k).or_insert(name);
        }
    }

    pub fn affinity(&self, t: &Track) -> f32 {
        let a: f32 = artist_key(t)
            .iter()
            .take(2)
            .map(|(k, _)| self.artist.get(k).copied().unwrap_or(0.0))
            .fold(0.0, f32::max);
        a + self.track.get(&t.id).copied().unwrap_or(0.0)
    }

    pub fn disliked(&self, t: &Track) -> bool {
        !self.liked.contains(&t.id)
            && (self.skips.get(&t.id).copied().unwrap_or(0) >= 2
                || self.track.get(&t.id).copied().unwrap_or(0.0) < -2.0)
    }

    pub fn played_within(&self, id: &str, secs: i64) -> bool {
        self.last_played
            .get(id)
            .map(|ts| now() - ts < secs)
            .unwrap_or(false)
    }

    fn co(&self, a: &str, b: &str) -> f32 {
        let k = if a < b {
            (a.to_string(), b.to_string())
        } else {
            (b.to_string(), a.to_string())
        };
        self.co.get(&k).copied().unwrap_or(0.0)
    }

    pub fn clusters(&self, max: usize) -> Vec<Vec<String>> {
        let mut ranked: Vec<(&String, &f32)> =
            self.artist.iter().filter(|(_, s)| **s > 0.3).collect();
        ranked.sort_by(|a, b| b.1.total_cmp(a.1).then(a.0.cmp(b.0)));
        let mut used: HashSet<String> = HashSet::new();
        let mut out = Vec::new();
        for (a, _) in &ranked {
            if out.len() >= max {
                break;
            }
            if used.contains(*a) {
                continue;
            }
            let mut near: Vec<(String, f32)> = ranked
                .iter()
                .filter(|(b, _)| !used.contains(*b) && *b != *a)
                .map(|(b, s)| ((*b).clone(), self.co(a, b) * s.sqrt()))
                .filter(|(_, w)| *w > 0.25)
                .collect();
            near.sort_by(|x, y| y.1.total_cmp(&x.1));
            let mut c = vec![(*a).clone()];
            c.extend(near.into_iter().take(4).map(|x| x.0));
            for x in &c {
                used.insert(x.clone());
            }
            out.push(c);
        }
        out
    }

    fn tracks_of(&self, artists: &[String]) -> Vec<Track> {
        let set: HashSet<&String> = artists.iter().collect();
        let mut v: Vec<Track> = self
            .known
            .values()
            .filter(|t| {
                !t.is_local()
                    && primary(t).map(|a| set.contains(&a)).unwrap_or(false)
                    && !self.disliked(t)
            })
            .cloned()
            .collect();
        v.sort_by(|a, b| {
            self.affinity(b)
                .total_cmp(&self.affinity(a))
                .then(a.id.cmp(&b.id))
        });
        v
    }
}

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407)
            | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = (self.next_u64() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
    }
}

pub fn spread(v: Vec<Track>, gap: usize) -> Vec<Track> {
    let mut pending: Vec<Track> = v;
    let mut out: Vec<Track> = Vec::with_capacity(pending.len());
    while !pending.is_empty() {
        let recent: Vec<Option<String>> = out.iter().rev().take(gap).map(primary).collect();
        let i = pending
            .iter()
            .position(|t| !recent.contains(&primary(t)))
            .unwrap_or(0);
        out.push(pending.remove(i));
    }
    out
}

fn cap(v: Vec<Track>, max: usize) -> Vec<Track> {
    let mut n: HashMap<Option<String>, usize> = HashMap::new();
    v.into_iter()
        .filter(|t| {
            let c = n.entry(primary(t)).or_default();
            *c += 1;
            *c <= max
        })
        .collect()
}

fn dedupe(v: Vec<Track>, seen: &mut HashSet<String>) -> Vec<Track> {
    v.into_iter()
        .filter(|t| seen.insert(t.id.clone()) && seen.insert(song_key(t)))
        .collect()
}

pub fn rank_autoplay(p: &Profile, queue: &[Track], radio: Vec<Track>) -> Vec<Track> {
    let mut seen: HashSet<String> = HashSet::new();
    for t in queue {
        seen.insert(t.id.clone());
        seen.insert(song_key(t));
    }
    let n = radio.len().max(1) as f32;
    let mut scored: Vec<(f32, Track)> = radio
        .into_iter()
        .enumerate()
        .filter(|(_, t)| !p.disliked(t) && !p.played_within(&t.id, 3 * 3600))
        .map(|(i, t)| {
            let order = 1.0 - i as f32 / n;
            let aff = p.affinity(&t).clamp(-3.0, 6.0) / 6.0;
            let fresh = if p.known.contains_key(&t.id) {
                0.0
            } else {
                0.15
            };
            (order * 1.2 + aff * 0.8 + fresh, t)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let v = dedupe(scored.into_iter().map(|x| x.1).collect(), &mut seen);
    spread(v, 2)
}

pub fn offline_autoplay(
    p: &Profile,
    seed: &Track,
    queue: &[Track],
    pool: Vec<Track>,
) -> Vec<Track> {
    let ids: HashSet<&String> = queue.iter().map(|t| &t.id).collect();
    let sa = primary(seed);
    let mut scored: Vec<(f32, Track)> = pool
        .into_iter()
        .filter(|t| !ids.contains(&t.id) && !p.disliked(t) && !p.played_within(&t.id, 2 * 3600))
        .map(|t| {
            let pa = primary(&t);
            let same = if pa == sa { 1.5 } else { 0.0 };
            let co = match (&sa, &pa) {
                (Some(a), Some(b)) if a != b => p.co(a, b),
                _ => 0.0,
            };
            (same + co + p.affinity(&t) * 0.3, t)
        })
        .collect();
    let mut rng = Rng::new(now() as u64);
    scored
        .iter_mut()
        .for_each(|x| x.0 += (rng.next_u64() % 1000) as f32 / 1000.0);
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    spread(scored.into_iter().map(|x| x.1).take(25).collect(), 2)
}

pub fn path(dir: &std::path::Path) -> PathBuf {
    dir.join("foryou.json")
}

pub fn load(dir: &std::path::Path) -> Option<ForYou> {
    serde_json::from_slice(&std::fs::read(path(dir)).ok()?).ok()
}

pub fn stale(f: &Option<ForYou>, p: &Profile) -> bool {
    match f {
        None => true,
        Some(f) => f.day != today() || (f.mixes.is_empty() && p.plays >= f.plays + 8),
    }
}

pub async fn build(yt: &Yt, lib: &Library, dir: &std::path::Path) -> ForYou {
    let p = Profile::build(lib);
    let day = today();
    let clusters = if p.plays + p.liked.len() >= 6 {
        p.clusters(6)
    } else {
        vec![]
    };
    let mut seeds: Vec<(usize, Track)> = Vec::new();
    let mut own: Vec<Vec<Track>> = Vec::new();
    for (i, c) in clusters.iter().enumerate() {
        let tracks = p.tracks_of(c);
        let mut picks: Vec<Track> = tracks.iter().take(6).cloned().collect();
        Rng::new(day as u64 * 31 + i as u64).shuffle(&mut picks);
        seeds.extend(
            picks
                .into_iter()
                .take(if i < 2 { 3 } else { 2 })
                .map(|t| (i, t)),
        );
        own.push(tracks);
    }
    let radios = futures_util::future::join_all(seeds.iter().map(|(_, t)| yt.radio(&t.id))).await;
    let mut pools: Vec<Vec<Track>> = vec![Vec::new(); clusters.len()];
    let mut seen_count: HashMap<String, (u32, Track)> = HashMap::new();
    for ((ci, _), r) in seeds.iter().zip(radios) {
        let Ok(list) = r else { continue };
        for t in list.into_iter().skip(1) {
            if t.is_local() || p.disliked(&t) {
                continue;
            }
            let e = seen_count.entry(t.id.clone()).or_insert((0, t.clone()));
            e.0 += 1;
            pools[*ci].push(t);
        }
    }
    let mut used_covers: HashSet<String> = HashSet::new();
    let mut mixes = Vec::new();
    for (i, c) in clusters.iter().enumerate() {
        let mut rng = Rng::new(day as u64 * 7919 + i as u64);
        let mut mine: Vec<Track> = own[i]
            .iter()
            .filter(|t| !p.played_within(&t.id, 6 * 3600))
            .take(14)
            .cloned()
            .collect();
        rng.shuffle(&mut mine);
        let mut fresh = pools[i].clone();
        fresh.sort_by(|a, b| p.affinity(b).total_cmp(&p.affinity(a)));
        let mut seen = HashSet::new();
        let mine = dedupe(mine, &mut seen);
        let mut fresh = dedupe(fresh, &mut seen);
        fresh.truncate(30);
        rng.shuffle(&mut fresh);
        let mut merged = Vec::new();
        let (mut a, mut b) = (mine.into_iter(), fresh.into_iter());
        loop {
            let x = a.next();
            let y = b.next();
            let z = b.next();
            if x.is_none() && y.is_none() {
                break;
            }
            merged.extend(x);
            merged.extend(y);
            merged.extend(z);
        }
        let tracks = spread(cap(merged, 12), 2);
        if tracks.len() < 8 {
            continue;
        }
        let names: Vec<String> = c
            .iter()
            .take(3)
            .filter_map(|k| p.names.get(k).cloned())
            .collect();
        let subtitle = match names.len() {
            0 => String::new(),
            1 => format!("{} and more", names[0]),
            _ => format!("{} and more", names.join(", ")),
        };
        let cover = tracks
            .iter()
            .find(|t| {
                primary(t).as_ref() == c.first()
                    && !t.cover.is_empty()
                    && used_covers.insert(t.cover.clone())
            })
            .or_else(|| tracks.iter().find(|t| !t.cover.is_empty()))
            .map(|t| t.cover.clone())
            .unwrap_or_default();
        mixes.push(Mix {
            title: format!("Daily Mix {}", mixes.len() + 1),
            subtitle,
            cover,
            tracks,
        });
    }
    let mut discover: Vec<(f32, Track)> = seen_count
        .into_values()
        .filter(|(_, t)| !p.known.contains_key(&t.id))
        .map(|(n, t)| {
            let known_artist = primary(&t)
                .map(|a| p.artist.contains_key(&a))
                .unwrap_or(false);
            (
                n as f32
                    + p.affinity(&t).clamp(0.0, 4.0) * 0.2
                    + if known_artist { 0.0 } else { 1.5 },
                t,
            )
        })
        .collect();
    discover.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
    let mut seen = HashSet::new();
    let discover = spread(
        cap(
            dedupe(discover.into_iter().map(|x| x.1).collect(), &mut seen),
            2,
        )
        .into_iter()
        .take(24)
        .collect(),
        1,
    );
    let f = ForYou {
        day,
        plays: p.plays,
        mixes,
        discover,
    };
    if (!f.mixes.is_empty() || !f.discover.is_empty())
        && let Ok(b) = serde_json::to_vec(&f)
    {
        let tmp = path(dir).with_extension("tmp");
        if std::fs::write(&tmp, b).is_ok() {
            let _ = std::fs::rename(&tmp, path(dir));
        }
    }
    f
}

pub fn forgotten(p: &Profile, lib: &Library) -> Vec<Track> {
    let cutoff = 21 * 86400;
    let mut v: Vec<Track> = lib
        .liked()
        .into_iter()
        .filter(|t| !t.is_local() && !p.played_within(&t.id, cutoff))
        .collect();
    let mut rng = Rng::new(today() as u64);
    rng.shuffle(&mut v);
    v.truncate(20);
    v
}
