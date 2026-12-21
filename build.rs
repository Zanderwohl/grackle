//! The browser has no directory listing. Index the shipped pack at build time and embed
//! files read synchronously by the pack loaders. Bevy streams audio by URL when played.
use std::{env, fs, path::Path};

fn visit(root: &Path, folder: &Path, entries: &mut Vec<String>, media: &mut Vec<String>, media_dir: &Path) {
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            visit(root, &path, entries, media, media_dir);
        } else if entry.file_type().unwrap().is_file() {
            let key = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            let size = entry.metadata().unwrap().len();
            let data = match path.extension().and_then(|x| x.to_str()) {
                Some("wav" | "ogg" | "flac" | "mp3" | "aiff") => {
                    let bytes = fs::read(&path).unwrap();
                    let hash = blake3::hash(&bytes);
                    let extension = path.extension().unwrap().to_str().unwrap();
                    fs::write(media_dir.join(format!("{hash}.{extension}")), bytes).unwrap();
                    media.push(format!("({key:?}, {:?})", hash.as_bytes()));
                    "None".into()
                }
                _ => format!("Some(include_bytes!({path:?}) as &[u8])"),
            };
            entries.push(format!("({key:?}, {size}, {data})"));
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_ARCH").unwrap() != "wasm32" {
        return;
    }
    println!("cargo:rerun-if-changed=assets/default");
    let root = fs::canonicalize("assets/default").unwrap();
    let mut entries = Vec::new();
    let mut media = Vec::new();
    let out = env::var_os("OUT_DIR").unwrap();
    let media_dir = Path::new(&out).join("browser-media");
    if media_dir.exists() { fs::remove_dir_all(&media_dir).unwrap(); }
    fs::create_dir(&media_dir).unwrap();
    visit(&root, &root, &mut entries, &mut media, &media_dir);
    media.sort();
    entries.sort();
    fs::write(
        Path::new(&out).join("browser_media.rs"),
        format!("&[{}]", media.join(",\n")),
    )
    .unwrap();
    fs::write(
        Path::new(&out).join("browser_pack.rs"),
        format!("&[{}]", entries.join(",\n")),
    )
    .unwrap();
}
