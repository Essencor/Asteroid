pub mod app;
pub mod art;
pub mod discord;
pub mod dl;
pub mod faces;
pub mod fresh;
pub mod google;
pub mod lastfm;
pub mod library;
pub mod lyrics;
pub mod matching;
pub mod media;
pub mod model;
#[cfg(all(unix, not(target_os = "android")))]
pub mod mpris;
#[cfg(windows)]
#[path = "smtc.rs"]
pub mod mpris;
pub mod net;
pub mod proxy;
pub mod reco;
pub mod secret;
pub mod spotify;
pub mod tools;
pub mod update;
pub mod viz;
pub mod warp;
pub mod yt;

#[cfg(target_os = "android")]
pub(crate) fn android_log(msg: &str) {
    unsafe extern "C" {
        fn __android_log_write(
            prio: i32,
            tag: *const core::ffi::c_char,
            text: *const core::ffi::c_char,
        ) -> i32;
    }
    if let (Ok(tag), Ok(text)) = (
        std::ffi::CString::new("korimako"),
        std::ffi::CString::new(msg.replace('\0', " ")),
    ) {
        unsafe { __android_log_write(6, tag.as_ptr(), text.as_ptr()) };
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub fn android_main(app: slint::android::AndroidApp) {
    std::panic::set_hook(Box::new(|info| {
        android_log(&format!("panic: {info}"));
    }));
    let data_dir = app
        .internal_data_path()
        .or_else(|| Some(std::path::PathBuf::from("/data/data/io.github.fiordland.korimako/files")));
    if let Some(ref d) = data_dir {
        tools::set_android_data_dir(d.clone());
    }
    if let Err(e) = slint::android::init(app) {
        android_log(&format!("slint::android::init failed: {e}"));
        return;
    }
    if let Err(e) = app::run(data_dir) {
        android_log(&format!("app::run failed: {e:#}"));
    }
}
