fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        winresource::WindowsResource::new().set_icon("installer/tinylis.ico").compile().expect("значок и сведения о версии");
    }
}
