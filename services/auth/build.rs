//! Compiles the service's stylesheet, so the binary carries it and a broken stylesheet fails the build.

fn main() {
    let source = "styles/main.scss";
    println!("cargo::rerun-if-changed=styles");
    println!("cargo::rerun-if-changed=migrations");
    let css = grass::from_path(source, &grass::Options::default().style(grass::OutputStyle::Compressed))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("main.css");
    let theme = "../../web/static/grackle.css";
    println!("cargo::rerun-if-changed={theme}");
    let theme = std::fs::read_to_string(theme).expect("read Grackle site stylesheet");
    std::fs::write(&out, format!("{theme}\n{css}")).unwrap_or_else(|error| panic!("{}: {error}", out.display()));
}
