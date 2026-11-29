#[derive(Debug, Clone, Copy)]
pub enum Ctl {
    Raise,
    Play,
    Pause,
    Toggle,
    Next,
    Prev,
    Stop,
    Seek(i64),
    SetPos(i64),
    Volume(f64),
}

#[derive(Clone, Default)]
pub struct Meta {
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub art: String,
    pub length_us: i64,
}
