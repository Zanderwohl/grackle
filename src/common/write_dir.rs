//! Where this process writes what it derives or is sent: `cache/`, `logs/` and `downloads/`. The
//! working directory unless `--write-dir` or [`ENV`] names another folder, so several servers can
//! read one `assets/` and each write to a folder of its own.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The environment variable `--write-dir` overrides.
pub const ENV: &str = "GRACKLE_WRITE_DIR";

static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Called once, before the log is set up or any cache is read. A later call changes nothing,
/// since paths already handed out would then disagree with new ones.
pub fn set(root: PathBuf) {
    let _ = ROOT.set(root);
}

pub fn chosen(flag: Option<PathBuf>) -> Option<PathBuf> {
    flag.or_else(|| std::env::var_os(ENV).filter(|value| !value.is_empty()).map(PathBuf::from))
}

/// Empty when unset, so joined paths stay relative to the working directory.
pub fn root() -> &'static Path {
    ROOT.get().map_or(Path::new(""), PathBuf::as_path)
}

pub fn cache() -> PathBuf {
    root().join("cache")
}

pub fn logs() -> PathBuf {
    root().join("logs")
}

pub fn downloads() -> PathBuf {
    root().join("downloads")
}

pub fn objects() -> PathBuf {
    downloads().join("objects")
}

/// Makes the folder, so a bad `--write-dir` is refused at startup and not as a cache that
/// silently never writes.
pub fn create(root: &Path) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|error| format!("{}: {error}", root.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_paths_are_relative_to_the_working_directory() {
        assert_eq!(cache(), PathBuf::from("cache"));
        assert_eq!(objects(), PathBuf::from("downloads/objects"));
    }

    #[test]
    fn the_flag_outranks_the_environment() {
        assert_eq!(chosen(Some("flag".into())), Some(PathBuf::from("flag")));
    }
}
