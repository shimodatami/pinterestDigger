use crate::gallery::{RASTER, Slide, Source, pin_url, raster_path, usable_seed_resolution};
use reqwest::blocking::{Client, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::{Component, Path, PathBuf, Prefix},
    time::Duration,
};

#[derive(Clone)]
pub struct Eagle {
    client: Client,
    port: u16,
}

#[derive(Deserialize)]
struct Reply<T> {
    status: String,
    data: Option<T>,
}
#[derive(Deserialize)]
struct LibraryInfo {
    library: Library,
}
#[derive(Deserialize)]
struct Library {
    path: PathBuf,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    id: String,
    name: String,
    ext: Option<String>,
    url: Option<String>,
    size: Option<u64>,
    width: Option<u32>,
    height: Option<u32>,
    folders: Option<Vec<String>>,
    tags: Option<Vec<String>>,
    #[serde(default)]
    is_deleted: bool,
}

pub struct LibraryPins {
    pub seeds: Vec<Slide>,
    pub registered: HashSet<String>,
    pub groups: HashMap<String, Vec<String>>,
}

impl Eagle {
    pub fn new(port: u16) -> Self {
        Self {
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(2))
                .timeout(Duration::from_secs(5))
                .build()
                .expect("local HTTP client"),
            port,
        }
    }
    fn endpoint(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
    fn get<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, String> {
        let reply: Reply<T> =
            self.response(self.client.get(self.endpoint(path)).query(query).send())?;
        if reply.status != "success" {
            return Err("Eagle rejected the request.".into());
        }
        reply.data.ok_or_else(|| "Eagle returned no data.".into())
    }
    fn response<T: serde::de::DeserializeOwned>(
        &self,
        reply: reqwest::Result<Response>,
    ) -> Result<T, String> {
        let response = reply.map_err(|e| {
            if e.is_connect() {
                "Open Eagle, then try connecting again."
            } else {
                "Eagle did not respond."
            }
        })?;
        if !response.status().is_success() {
            return Err(format!(
                "Eagle request failed (HTTP {}).",
                response.status().as_u16()
            ));
        }
        let mut body = Vec::new();
        response
            .take(12_000_001)
            .read_to_end(&mut body)
            .map_err(|_| "Could not read the response from Eagle.")?;
        if body.len() > 12_000_000 {
            return Err("The response from Eagle is too large.".into());
        }
        serde_json::from_slice(&body).map_err(|_| "Unexpected response from Eagle.".into())
    }
    pub fn library_pins(&self, skip_small: bool) -> Result<LibraryPins, String> {
        const PAGE_SIZE: usize = 200;
        let started = std::time::Instant::now();
        let mut offset = 0;
        let mut pins = HashSet::new();
        let mut registered = HashSet::new();
        let mut seeds = Vec::new();
        let mut groups = HashMap::new();
        loop {
            if started.elapsed() > Duration::from_secs(20) || offset >= 20_000 {
                break;
            }
            let page = self.list(offset, PAGE_SIZE, "CREATEDATE")?;
            let len = page.len();
            for item in page {
                if item.is_deleted
                    || !valid_id(&item.id)
                    || !item
                        .ext
                        .as_deref()
                        .is_some_and(|e| RASTER.contains(&e.to_ascii_lowercase().as_str()))
                {
                    continue;
                }
                let Some(pin) = item.url.as_deref().and_then(pin_url) else {
                    continue;
                };
                // Resolution limits what we display, not what is already in Eagle.
                registered.insert(pin.clone());
                if skip_small
                    && item
                        .width
                        .zip(item.height)
                        .is_some_and(|(w, h)| w > 0 && h > 0 && !usable_seed_resolution(w, h))
                {
                    continue;
                }
                if pins.insert(pin.clone()) {
                    let labels = item
                        .folders
                        .unwrap_or_default()
                        .into_iter()
                        .map(|v| format!("folder:{v}"))
                        .chain(
                            item.tags
                                .unwrap_or_default()
                                .into_iter()
                                .map(|v| format!("tag:{}", v.trim().to_lowercase())),
                        )
                        .collect();
                    groups.insert(pin.clone(), labels);
                    seeds.push(Slide {
                        name: item.name,
                        pin: Some(pin),
                        related_to: None,
                        source: Source::Eagle(item.id),
                    });
                }
            }
            offset += len;
            if len < PAGE_SIZE {
                break;
            }
        }
        // An empty search is not an API failure. Online viewers can start from home.
        Ok(LibraryPins {
            seeds,
            registered,
            groups,
        })
    }
    fn list(&self, offset: usize, limit: usize, order: &str) -> Result<Vec<Item>, String> {
        self.get(
            "/api/item/list",
            &[
                ("offset", &offset.to_string()),
                ("limit", &limit.to_string()),
                ("orderBy", order),
            ],
        )
    }
    fn save_window(&self) -> Result<Vec<Item>, String> {
        // Eagle 4.0.0 returns recent imports first for CREATEDATE, opposite
        // the documented sign. Compare the same two ends before and after import.
        const LIMIT: usize = 80;
        let mut items = self.list(0, LIMIT, "CREATEDATE")?;
        if items.len() == LIMIT {
            items.extend(self.list(0, LIMIT, "-CREATEDATE")?);
            items.sort_unstable_by(|a, b| a.id.cmp(&b.id));
            items.dedup_by(|a, b| a.id == b.id);
        }
        Ok(items)
    }
    pub fn image_path(&self, id: &str) -> Result<PathBuf, String> {
        if !valid_id(id) {
            return Err("Invalid Eagle image ID.".into());
        }
        let library: LibraryInfo = self.get("/api/library/info", &[])?;
        let item: Item = self.get("/api/item/info", &[("id", id)])?;
        if item.id != id || item.is_deleted {
            return Err("This Eagle image was moved or deleted.".into());
        }
        let root = library
            .library
            .path
            .join("images")
            .canonicalize()
            .map_err(|_| "Eagle library image folder not found.")?;
        let dir = root
            .join(format!("{id}.info"))
            .canonicalize()
            .map_err(|_| "Eagle image folder not found.")?;
        if dir.parent() != Some(root.as_path()) {
            return Err("Image folder is outside the Eagle library.".into());
        }
        let mut originals = std::fs::read_dir(&dir)
            .map_err(|_| "Cannot read the Eagle image folder.")?
            .take(128)
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|file| {
                file.extension()
                    .and_then(|s| s.to_str())
                    .zip(item.ext.as_deref())
                    .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                    && !file
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|s| s.ends_with("_thumbnail"))
            });
        if let Some(file) = originals.next()
            && originals.next().is_none()
            && let Ok(candidate) = file.canonicalize()
            && candidate.parent() == Some(dir.as_path())
            && eagle_path(&candidate, id)
            && candidate.is_file()
        {
            return Ok(candidate);
        }
        let path: String = self.get("/api/item/thumbnail", &[("id", id)])?;
        let path = PathBuf::from(path);
        if !eagle_path(&path, id) {
            return Err("Eagle returned an invalid image path.".into());
        }
        let canonical = path.canonicalize().map_err(|_| "Eagle image not found.")?;
        if canonical.parent() != Some(dir.as_path())
            || !eagle_path(&canonical, id)
            || !canonical.is_file()
        {
            return Err("Could not read the Eagle image.".into());
        }
        Ok(canonical)
    }
    pub fn save(&self, slide: &Slide) -> Result<String, String> {
        let Source::Local(path) = &slide.source else {
            return Err("Already in Eagle or a demo image.".into());
        };
        if !path.is_file() || !raster_path(path) {
            return Err("No image file to save.".into());
        }
        let serializable_path = path.to_str().ok_or("Could not read the image filename.")?;
        let serializable_path = serializable_path
            .strip_prefix(r"\\?\")
            .filter(|p| p.as_bytes().get(1) == Some(&b':'))
            .unwrap_or(serializable_path);
        let mut payload = json!({"path":serializable_path,"name":slide.name});
        if let Some(pin) = slide.pin.as_deref().and_then(pin_url) {
            payload["website"] = json!(pin);
        }
        let size = path.metadata().map_err(|_| "No image file to save.")?.len();
        let original_library: LibraryInfo = self.get("/api/library/info", &[])?;
        let before: HashSet<String> = self
            .save_window()?
            .into_iter()
            .map(|item| item.id)
            .collect();
        let same_library = |new: LibraryInfo| new.library.path == original_library.library.path;
        if !same_library(self.get("/api/library/info", &[])?) {
            return Err("Eagle library changed. Nothing was saved.".into());
        }
        let reply: Reply<Value> = self.response(
            self.client
                .post(self.endpoint("/api/item/addFromPath"))
                .json(&payload)
                .send(),
        )?;
        if reply.status != "success" {
            return Err("Eagle could not save the image.".into());
        }
        let saved_matches = |item: &Item| {
            !item.is_deleted
                && !before.contains(&item.id)
                && valid_id(&item.id)
                && item.name == slide.name
                && item.size == Some(size)
                && item.url.as_deref().and_then(pin_url) == slide.pin
        };
        for wait_ms in [0, 200, 450, 750] {
            if wait_ms > 0 {
                std::thread::sleep(Duration::from_millis(wait_ms));
            }
            if !self.get("/api/library/info", &[]).is_ok_and(&same_library) {
                break;
            }
            let Ok(page) = self.save_window() else {
                continue;
            };
            let mut matching = page.iter().filter(|item| saved_matches(item));
            let Some(item) = matching.next() else {
                continue;
            };
            if matching.next().is_some() {
                break;
            }
            let Ok(exact) = self.get::<Item>("/api/item/info", &[("id", &item.id)]) else {
                continue;
            };
            if exact.id == item.id
                && saved_matches(&exact)
                && self.get("/api/library/info", &[]).is_ok_and(&same_library)
            {
                return Ok(exact.id);
            }
        }
        Err("Save not confirmed. Check Eagle before saving again.".into())
    }
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
fn eagle_path(path: &Path, id: &str) -> bool {
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && raster_path(path)
        && path
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case(&format!("{id}.info")))
        && path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .is_some_and(|s| s.eq_ignore_ascii_case("images"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn eagle_thumb_requires_local_drive_and_matching_id() {
        let dir = std::env::temp_dir().join(r"example.library\images");
        let thumb = dir.join(r"ABC.info\test_thumbnail.png");
        assert!(eagle_path(&thumb, "ABC"));
        let extended = format!(r"\\?\{}", thumb.display());
        assert!(eagle_path(Path::new(&extended), "ABC"));
        assert!(!eagle_path(
            Path::new(r"\\server\pictures.library\images\ABC.info\test.png"),
            "ABC"
        ));
        assert!(!eagle_path(&dir.join(r"OTHER.info\test.png"), "ABC"));
        assert!(!eagle_path(&dir.join(r"ABC.info\test.svg"), "ABC"));
    }
    #[test]
    fn eagle_id_is_not_a_path_or_query() {
        assert!(valid_id("TEST01234"));
        assert!(!valid_id("../x?a=b"));
    }
}
