//! Compiles the service's stylesheet, so the binary carries it and a broken stylesheet fails the build.

fn main() {
    let source = "styles/main.scss";
    println!("cargo::rerun-if-changed=styles");
    let css = grass::from_path(source, &grass::Options::default().style(grass::OutputStyle::Compressed))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("main.css");
    std::fs::write(&out, css).unwrap_or_else(|error| panic!("{}: {error}", out.display()));
}
