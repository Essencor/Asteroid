use material_colors::color::Rgb;
use material_colors::dynamic_color::Variant;
use material_colors::scheme::Scheme;
use material_colors::theme::ThemeBuilder;

pub struct Pixels {
    pub rgba: Vec<u8>,
    pub size: u32,
}

pub fn hires(url: &str, size: u32) -> String {
    if (url.contains("googleusercontent.com") || url.contains("ggpht.com"))
        && let Some(i) = url.rfind('=')
    {
        return format!("{}=w{size}-h{size}-l90-rj", &url[..i]);
    }
    url.to_string()
}

pub fn decode(bytes: &[u8], size: u32) -> Option<Pixels> {
    let img = image::load_from_memory(bytes).ok()?;
    let (w, h) = (img.width(), img.height());
    let side = w.min(h);
    if side == 0 {
        return None;
    }
    let cropped = img.crop_imm((w - side) / 2, (h - side) / 2, side, side);
    let out = if side > size {
        cropped.resize_exact(size, size, image::imageops::FilterType::Triangle)
    } else {
        cropped
    };
    let rgba = out.to_rgba8();
    let s = rgba.width();
    Some(Pixels {
        rgba: rgba.into_raw(),
        size: s,
    })
}

static CACHE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

pub fn set_cache(dir: std::path::PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    let _ = CACHE.set(dir);
}

fn cache_path(url: &str) -> Option<std::path::PathBuf> {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in url.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    Some(CACHE.get()?.join(format!("{h:016x}")))
}

pub async fn fetch(http: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    if url.starts_with('/') {
        return tokio::fs::read(url).await.ok();
    }
    let cp = cache_path(url);
    if let Some(p) = &cp
        && let Ok(b) = tokio::fs::read(p).await
    {
        return Some(b);
    }
    let r = http.get(url).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let b = r.bytes().await.ok()?.to_vec();
    if let Some(p) = cp {
        let tmp = p.with_extension("tmp");
        if tokio::fs::write(&tmp, &b).await.is_ok() {
            let _ = tokio::fs::rename(&tmp, &p).await;
        }
    }
    Some(b)
}

pub fn prune_cache(max_bytes: u64) {
    let Some(dir) = CACHE.get() else { return };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut v: Vec<(std::time::SystemTime, u64, std::path::PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((
                m.accessed().or_else(|_| m.modified()).ok()?,
                m.len(),
                e.path(),
            ))
        })
        .collect();
    let mut total: u64 = v.iter().map(|x| x.1).sum();
    if total <= max_bytes {
        return;
    }
    v.sort_by_key(|x| x.0);
    for (_, n, p) in v {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total -= n;
        }
    }
}

pub async fn load(http: &reqwest::Client, url: &str, size: u32) -> Option<Pixels> {
    let bytes = fetch(http, url).await?;
    tokio::task::spawn_blocking(move || decode(&bytes, size))
        .await
        .ok()?
}

pub fn source_color(p: &Pixels) -> Rgb {
    let step = (p.size as usize / 48).max(1);
    let mut px = Vec::new();
    for y in (0..p.size as usize).step_by(step) {
        for x in (0..p.size as usize).step_by(step) {
            let i = (y * p.size as usize + x) * 4;
            if p.rgba[i + 3] > 200 {
                px.push(Rgb::new(p.rgba[i], p.rgba[i + 1], p.rgba[i + 2]));
            }
        }
    }
    if px.is_empty() {
        return Rgb::new(0x8e, 0xc5, 0xff);
    }
    material_colors::image::extract_color(&px)
}

pub fn scheme(source: Rgb) -> Scheme {
    ThemeBuilder::with_source(source)
        .variant(Variant::TonalSpot)
        .build()
        .schemes
        .dark
}

pub fn backdrop(p: &Pixels) -> Pixels {
    let Some(img) = image::RgbaImage::from_raw(p.size, p.size, p.rgba.clone()) else {
        return Pixels {
            rgba: vec![0; 4],
            size: 1,
        };
    };
    let small = image::imageops::resize(&img, 48, 48, image::imageops::FilterType::Triangle);
    let b = image::imageops::blur(&small, 5.0);
    let mut out = image::imageops::resize(&b, 96, 96, image::imageops::FilterType::CatmullRom);
    for px in out.pixels_mut() {
        for c in &mut px.0[..3] {
            *c = (*c as f32 * 0.8) as u8;
        }
        px.0[3] = 255;
    }
    Pixels {
        rgba: out.into_raw(),
        size: 96,
    }
}
