use pinterest_digger::gallery::{Settings, raster_path};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

pub(crate) fn plain(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}
pub(crate) fn directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && plain(&m))
}
pub(crate) fn managed(path: &Path) -> bool {
    let Some((pin, content)) = path
        .file_stem()
        .and_then(|v| v.to_str())
        .and_then(|v| v.split_once('-'))
    else {
        return false;
    };
    [pin, content]
        .into_iter()
        .all(|v| v.len() == 16 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        && raster_path(path)
}

// Never follow a junction or enumerate Eagle, WebView2 or the legacy cache.
// Keep the playing frame, the near history and any prepared frames, even if
// that makes the target temporarily unattainable.
pub fn prune(root: &Path, prefs: Settings, protected: &HashSet<PathBuf>) -> HashSet<PathBuf> {
    let mut removed = HashSet::new();
    let dir = root.join("cache-hd");
    if (prefs.cache_days == 0 && prefs.cache_mib == 0) || !directory(root) || !directory(&dir) {
        return removed;
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if !managed(&path) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() || !plain(&meta) {
            continue;
        }
        if let Ok(time) = meta.modified() {
            files.push((time, path, meta.len()));
        }
    }
    let now = SystemTime::now();
    let age = Duration::from_secs(prefs.cache_days * 86400);
    let budget = prefs.cache_mib * 1024 * 1024;
    let mut total = files.iter().map(|r| r.2).sum::<u64>();
    files.sort_unstable();
    let sources = root.join("cache-sources");
    for (time, path, len) in files {
        let expired = prefs.cache_days != 0 && now.duration_since(time).is_ok_and(|d| d >= age);
        if !expired && (budget == 0 || total <= budget) {
            break;
        }
        if protected.contains(&path) {
            continue;
        }
        let Ok(m) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !plain(&m) || !m.is_file() || m.len() != len || m.modified().ok() != Some(time) {
            continue;
        }
        if fs::remove_file(&path).is_err() {
            continue;
        }
        total -= len;
        if directory(&sources)
            && let Some(name) = path.file_name()
        {
            for ext in ["pin", "root", "clip1"] {
                let bound = if ext == "clip1" { 1024 } else { 32 };
                let index = sources.join(name).with_extension(ext);
                if fs::symlink_metadata(&index)
                    .is_ok_and(|m| m.is_file() && plain(&m) && m.len() <= bound)
                {
                    let _ = fs::remove_file(index);
                }
            }
        }
        removed.insert(path);
    }
    removed
}
