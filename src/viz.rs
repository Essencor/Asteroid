use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

pub const BARS: usize = 48;

pub struct Viz {
    pub bars: Arc<Mutex<Vec<f32>>>,
    child: Mutex<Option<Child>>,
    conf: std::path::PathBuf,
}

impl Viz {
    pub fn new(dir: &Path) -> Option<Self> {
        which("cava")?;
        let conf = dir.join("cava.conf");
        let text = format!(
            "[general]\nbars = {BARS}\nframerate = 60\nautosens = 1\nlower_cutoff_freq = 40\nhigher_cutoff_freq = 12000\n[input]\nmethod = pipewire\nsource = auto\n[output]\nmethod = raw\nchannels = stereo\nmono_option = average\nraw_target = /dev/stdout\ndata_format = ascii\nascii_max_range = 1000\nbar_delimiter = 59\nframe_delimiter = 10\n[smoothing]\nnoise_reduction = 70\nmonstercat = 1\n"
        );
        let _ = std::fs::create_dir_all(dir);
        std::fs::write(&conf, text).ok()?;
        Some(Viz {
            bars: Arc::new(Mutex::new(vec![0.0; BARS])),
            child: Mutex::new(None),
            conf,
        })
    }

    pub fn start(&self) {
        let mut c = self.child.lock().unwrap();
        if c.is_some() {
            return;
        }
        let Ok(mut ch) = Command::new("cava")
            .arg("-p")
            .arg(&self.conf)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        let out = ch.stdout.take().unwrap();
        let bars = self.bars.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(out);
            let mut line = String::new();
            let mut v = Vec::with_capacity(BARS);
            loop {
                line.clear();
                match r.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                v.clear();
                v.extend(
                    line.trim()
                        .split(';')
                        .filter(|x| !x.is_empty())
                        .map(|x| x.parse::<f32>().unwrap_or(0.0) / 1000.0),
                );
                if v.len() == BARS {
                    bars.lock().unwrap().copy_from_slice(&v);
                }
            }
            bars.lock().unwrap().iter_mut().for_each(|x| *x = 0.0);
        });
        *c = Some(ch);
    }

    pub fn stop(&self) {
        if let Some(mut ch) = self.child.lock().unwrap().take() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }
}

impl Drop for Viz {
    fn drop(&mut self) {
        self.stop();
    }
}

fn which(b: &str) -> Option<std::path::PathBuf> {
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join(b))
            .find(|f| f.is_file())
    })
}
