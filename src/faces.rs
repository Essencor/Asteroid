use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::art::Pixels;

fn shape() -> &'static Vec<(f32, f32)> {
    static S: OnceLock<Vec<(f32, f32)>> = OnceLock::new();
    S.get_or_init(|| {
        let src = include_str!("../ui/shapes.slint");
        let line = src
            .lines()
            .find(|l| l.contains("cookie7:"))
            .unwrap_or_default();
        let body = line.split('"').nth(1).unwrap_or_default();
        let nums: Vec<f32> = body
            .split_whitespace()
            .filter_map(|t| t.parse().ok())
            .collect();
        nums.as_chunks::<2>()
            .0
            .iter()
            .map(|c| (c[0] / 100.0, c[1] / 100.0))
            .collect()
    })
}

fn inside(p: &[(f32, f32)], x: f32, y: f32) -> bool {
    let mut c = false;
    let mut j = p.len() - 1;
    for i in 0..p.len() {
        let (xi, yi) = p[i];
        let (xj, yj) = p[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            c = !c;
        }
        j = i;
    }
    c
}

fn alpha(n: usize) -> Arc<Vec<u8>> {
    static C: OnceLock<Mutex<HashMap<usize, Arc<Vec<u8>>>>> = OnceLock::new();
    let c = C.get_or_init(Default::default);
    if let Some(m) = c.lock().unwrap().get(&n) {
        return m.clone();
    }
    let p = shape();
    let f = n as f32;
    const SS: usize = 4;
    let mut out = vec![0u8; n * n];
    for y in 0..n {
        for x in 0..n {
            let mut hit = 0;
            for sy in 0..SS {
                for sx in 0..SS {
                    let u = (x as f32 + (sx as f32 + 0.5) / SS as f32) / f;
                    let v = (y as f32 + (sy as f32 + 0.5) / SS as f32) / f;
                    if inside(p, u, v) {
                        hit += 1;
                    }
                }
            }
            out[y * n + x] = (hit * 255 / (SS * SS)) as u8;
        }
    }
    let m = Arc::new(out);
    c.lock().unwrap().insert(n, m.clone());
    m
}

pub fn mask(px: &mut Pixels) {
    if shape().len() < 3 {
        return;
    }
    let n = px.size as usize;
    let m = alpha(n);
    for (i, a) in m.iter().enumerate() {
        let a = *a as u32;
        for k in 0..4 {
            let v = &mut px.rgba[i * 4 + k];
            *v = (*v as u32 * a / 255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_corners_keeps_center() {
        assert!(shape().len() > 50);
        let mut px = Pixels {
            rgba: vec![255; 40 * 40 * 4],
            size: 40,
        };
        mask(&mut px);
        assert_eq!(px.rgba[3], 0);
        let c = (20 * 40 + 20) * 4;
        assert_eq!(px.rgba[c + 3], 255);
    }
}
