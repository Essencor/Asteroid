fn main() {
    slint_build::compile_with_config(
        "ui/app.slint",
        slint_build::CompilerConfiguration::new().with_style("material-dark".into()),
    )
    .unwrap();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("packaging/korimako.ico");
        if let Ok(windres) = std::env::var("WINDRES") {
            res.set_windres_path(&windres);
        }
        res.compile().unwrap();
    }
}
