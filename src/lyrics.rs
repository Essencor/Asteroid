use anyhow::Result;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Word {
    pub t: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Line {
    pub t: f64,
    pub end: f64,
    pub words: Vec<Word>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    pub synced: bool,
}

impl Lyrics {
    pub fn plain(text: &str) -> Self {
        let lines = text
            .lines()
            .map(|l| Line {
                t: -1.0,
                end: -1.0,
                words: split(l)
                    .into_iter()
                    .map(|w| Word {
                        t: -1.0,
                        end: -1.0,
                        text: w,
                    })
                    .collect(),
            })
            .collect();
        Lyrics {
            lines,
            synced: false,
        }
    }

    pub fn line_at(&self, p: f64) -> Option<usize> {
        if !self.synced {
            return None;
        }
        let i = self.lines.partition_point(|l| l.t <= p);
        if i == 0 { None } else { Some(i - 1) }
    }
}

fn split(l: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in l.chars() {
        cur.push(ch);
        if ch == ' ' {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn stamp(s: &str) -> Option<f64> {
    let (m, rest) = s.split_once(':')?;
    let m: f64 = m.trim().parse().ok()?;
    let sec: f64 = rest.trim().replace(',', ".").parse().ok()?;
    Some(m * 60.0 + sec)
}

pub fn parse_lrc(text: &str, duration: f64) -> Lyrics {
    let mut raw: Vec<(f64, String)> = Vec::new();
    for l in text.lines() {
        let mut rest = l.trim();
        let mut times = Vec::new();
        while rest.starts_with('[') {
            let Some(close) = rest.find(']') else { break };
            match stamp(&rest[1..close]) {
                Some(t) => times.push(t),
                None => break,
            }
            rest = &rest[close + 1..];
        }
        for t in times {
            raw.push((t, rest.trim().to_string()));
        }
    }
    raw.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    let mut lines = Vec::new();
    for (i, (t, body)) in raw.iter().enumerate() {
        let next =
            raw.get(i + 1)
                .map(|x| x.0)
                .unwrap_or(if duration > *t { duration } else { t + 6.0 });
        let mut words: Vec<Word> = Vec::new();
        if body.contains('<') {
            let mut s = body.as_str();
            let mut cur_t = *t;
            let mut pending = String::new();
            while !s.is_empty() {
                if s.starts_with('<')
                    && let Some(c) = s.find('>')
                    && let Some(nt) = stamp(&s[1..c])
                {
                    if !pending.is_empty() {
                        words.push(Word {
                            t: cur_t,
                            end: nt,
                            text: std::mem::take(&mut pending),
                        });
                    }
                    cur_t = nt;
                    s = &s[c + 1..];
                    continue;
                }
                let ch = s.chars().next().unwrap();
                pending.push(ch);
                s = &s[ch.len_utf8()..];
            }
            if !pending.is_empty() {
                words.push(Word {
                    t: cur_t,
                    end: next.min(cur_t + 1.5),
                    text: pending,
                });
            }
        }
        if words.is_empty() {
            let parts = split(body);
            let weight: Vec<f64> = parts
                .iter()
                .map(|w| w.trim().chars().count() as f64 + 2.0)
                .collect();
            let total: f64 = weight.iter().sum();
            let span = (next - t).max(0.3).min(0.42 * total.max(1.0) + 0.6);
            let mut at = *t;
            for (w, k) in parts.into_iter().zip(weight) {
                let d = if total > 0.0 { span * k / total } else { span };
                words.push(Word {
                    t: at,
                    end: at + d,
                    text: w,
                });
                at += d;
            }
        }
        let end = words
            .last()
            .map(|w| w.end)
            .unwrap_or(next)
            .min(next)
            .max(*t);
        lines.push(Line { t: *t, end, words });
    }
    Lyrics {
        lines,
        synced: true,
    }
}

pub async fn fetch(
    http: &reqwest::Client,
    title: &str,
    artist: &str,
    album: &str,
    duration: f64,
) -> Result<Option<Lyrics>> {
    let artist = artist.split([',', '&']).next().unwrap_or(artist).trim();
    let mut q: Vec<(&str, String)> = vec![
        ("track_name", title.to_string()),
        ("artist_name", artist.to_string()),
    ];
    if !album.is_empty() {
        q.push(("album_name", album.to_string()));
    }
    if duration > 0.0 {
        q.push(("duration", format!("{}", duration.round() as u64)));
    }
    let get = |path: &'static str, q: Vec<(&'static str, String)>| {
        http.get(format!("https://lrclib.net/api/{path}"))
            .header(
                "User-Agent",
                concat!(
                    "korimako/",
                    env!("CARGO_PKG_VERSION"),
                    " (https://github.com/Fiordland-Linux/korimako)"
                ),
            )
            .query(&q)
            .timeout(std::time::Duration::from_secs(12))
            .send()
    };
    let pick = |v: &serde_json::Value| -> Option<Lyrics> {
        if let Some(s) = v["syncedLyrics"].as_str().filter(|s| !s.trim().is_empty()) {
            let d = v["duration"].as_f64().unwrap_or(duration);
            return Some(parse_lrc(s, d));
        }
        None
    };
    if let Ok(r) = get("get", q.clone()).await
        && r.status().is_success()
        && let Ok(v) = r.json::<serde_json::Value>().await
        && let Some(l) = pick(&v)
    {
        return Ok(Some(l));
    }
    let r = get(
        "search",
        vec![
            ("track_name", title.to_string()),
            ("artist_name", artist.to_string()),
        ],
    )
    .await?;
    let v: serde_json::Value = r.json().await?;
    let mut best: Option<(f64, Lyrics)> = None;
    for e in v.as_array().into_iter().flatten() {
        let d = e["duration"].as_f64().unwrap_or(0.0);
        let off = if duration > 0.0 && d > 0.0 {
            (d - duration).abs()
        } else {
            5.0
        };
        if off > 12.0 {
            continue;
        }
        if let Some(l) = pick(e)
            && best.as_ref().map(|b| off < b.0).unwrap_or(true)
        {
            best = Some((off, l));
        }
    }
    Ok(best.map(|b| b.1))
}
