use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
use url::{Host, Url};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Eagle(String),
    Local(PathBuf),
    Demo(u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slide {
    pub name: String,
    pub pin: Option<String>,
    pub related_to: Option<String>,
    pub source: Source,
}

pub const RASTER: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp"];

pub fn usable_seed_resolution(width: u32, height: u32) -> bool {
    width.max(height) >= 960 && width.min(height) >= 480
}
pub fn raster_path(path: &Path) -> bool {
    path.extension()
        .and_then(|v| v.to_str())
        .is_some_and(|v| RASTER.contains(&v.to_ascii_lowercase().as_str()))
}

pub fn pin_url(raw: &str) -> Option<String> {
    let u = Url::parse(raw.trim()).ok()?;
    if !pinterest_origin(&u) {
        return None;
    }
    Some(format!(
        "https://www.pinterest.com/pin/{}/",
        pin_path_id(&u)?
    ))
}

pub(crate) fn pinterest_origin(u: &Url) -> bool {
    let Some(Host::Domain(host)) = u.host() else {
        return false;
    };
    const HOSTS: &[&str] = &[
        "pinterest.com",
        "pinterest.jp",
        "pinterest.co.uk",
        "pinterest.ca",
        "pinterest.de",
        "pinterest.fr",
        "pinterest.es",
        "pinterest.it",
        "pinterest.com.au",
    ];
    (host == "jp.pinterest.com" || HOSTS.contains(&host.strip_prefix("www.").unwrap_or(host)))
        && matches!(u.scheme(), "https" | "http")
        && u.username().is_empty()
        && u.password().is_none()
        && u.port().is_none()
}

pub(crate) fn pin_path_id(u: &Url) -> Option<&str> {
    let part = u.path().strip_prefix("/pin/")?;
    let part = part.strip_suffix('/').unwrap_or(part);
    if part.contains('/') {
        return None;
    }
    let id = part.rsplit_once("--").map_or(part, |(_, id)| id);
    ((1..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction {
    Deep,
    #[default]
    Balanced,
    Roam,
}
impl Direction {
    pub fn budget(self) -> usize {
        match self {
            Self::Deep => usize::MAX,
            Self::Balanced => 4,
            Self::Roam => 1,
        }
    }
}

#[derive(Copy, Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub seconds: u64,
    pub direction: Direction,
    pub skip_small: bool,
    pub show_cache: bool,
    pub cache_days: u64,
    pub cache_mib: u64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            seconds: 6,
            direction: Direction::Balanced,
            skip_small: true,
            show_cache: true,
            cache_days: 0,
            cache_mib: 0,
        }
    }
}
impl Settings {
    pub const SPEEDS: [u64; 4] = [3, 6, 10, 15];
    pub fn load(path: Option<&Path>) -> Self {
        path.and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<Self>(&b).ok())
            .map(|mut s| {
                if ![1, 7, 30].contains(&s.cache_days) {
                    s.cache_days = 0;
                }
                if ![128, 256, 512, 1024, 5120].contains(&s.cache_mib) {
                    s.cache_mib = 0;
                }
                if !Self::SPEEDS.contains(&s.seconds) {
                    s.seconds = Self::default().seconds;
                }
                s
            })
            .unwrap_or_default()
    }
    pub fn store(&self, path: Option<&Path>) -> Result<(), String> {
        let Some(path) = path else { return Ok(()) };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|_| "Could not create the settings folder.")?;
        }
        let raw = serde_json::to_vec_pretty(self).map_err(|_| "Could not encode settings.")?;
        std::fs::write(path, raw).map_err(|_| "Could not save settings.".into())
    }
}

pub fn shuffle_seeds(seeds: &mut [Slide]) {
    seeds.shuffle(&mut rand::rng());
}

pub fn route(seeds: &[Slide], pool: &[Slide], direction: Direction) -> Vec<Slide> {
    let mut used_pins = HashSet::new();
    let mut used_files = HashSet::new();
    let mut path = Vec::new();
    let mut add = |s: &Slide, path: &mut Vec<Slide>| {
        if s.pin.as_ref().is_some_and(|p| used_pins.contains(p)) {
            return false;
        }
        if let Source::Local(p) = &s.source
            && !used_files.insert(p.clone())
        {
            return false;
        }
        if let Some(p) = &s.pin {
            used_pins.insert(p.clone());
        }
        path.push(s.clone());
        true
    };
    for seed in seeds {
        if !add(seed, &mut path) {
            continue;
        }
        if let Some(pin) = &seed.pin {
            let mut budget = direction.budget();
            for s in pool.iter().filter(|s| s.related_to.as_ref() == Some(pin)) {
                if budget == 0 {
                    break;
                }
                if add(s, &mut path) {
                    budget -= 1;
                }
            }
        }
    }
    path
}

#[derive(Deserialize)]
struct LocalRow {
    path: PathBuf,
    name: Option<String>,
    pin: Option<String>,
    related_to: Option<String>,
}

pub fn local_slide(path: PathBuf) -> Option<Slide> {
    let path = path.canonicalize().ok()?;
    if !raster_path(&path) || !path.is_file() {
        return None;
    }
    let name = path.file_stem()?.to_string_lossy().into_owned();
    Some(Slide {
        name,
        pin: None,
        related_to: None,
        source: Source::Local(path),
    })
}

pub fn load_deck(path: &Path) -> Result<Vec<Slide>, String> {
    use std::io::Read;
    let f = std::fs::File::open(path).map_err(|_| "Could not open the image list.")?;
    let mut raw = Vec::new();
    f.take(2_000_001)
        .read_to_end(&mut raw)
        .map_err(|_| "Could not read the image list.")?;
    if raw.len() > 2_000_000 {
        return Err("The image list is too large.".into());
    }
    let rows: Vec<LocalRow> =
        serde_json::from_slice(&raw).map_err(|_| "Invalid image list JSON.")?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut result = Vec::new();
    for row in rows {
        let pin = row
            .pin
            .as_deref()
            .map(|s| pin_url(s).ok_or("Invalid pin URL in the image list."))
            .transpose()?;
        let related_to = row
            .related_to
            .as_deref()
            .map(|s| pin_url(s).ok_or("Invalid starting URL in the image list."))
            .transpose()?;
        let Some(mut slide) = local_slide(dir.join(row.path)) else {
            return Err("An image in the list could not be opened.".into());
        };
        if let Some(name) = row.name.filter(|s| !s.trim().is_empty()) {
            slide.name = name.chars().take(250).collect();
        }
        slide.pin = pin;
        slide.related_to = related_to;
        result.push(slide);
    }
    if result.is_empty() {
        return Err("The image list is empty.".into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(n: u8, p: Option<u8>) -> Slide {
        Slide {
            name: n.to_string(),
            pin: pin_url(&format!("https://www.pinterest.com/pin/{n}/")),
            related_to: p.and_then(|n| pin_url(&format!("https://www.pinterest.com/pin/{n}/"))),
            source: Source::Demo(n),
        }
    }
    #[test]
    fn japanese_pin_links_match_the_same_seed() {
        assert_eq!(
            pin_url("https://jp.pinterest.com/pin/123/").as_deref(),
            Some("https://www.pinterest.com/pin/123/")
        );
        assert!(pin_url("https://jp.pinterest.com.example.org/pin/123/").is_none());
    }
    #[test]
    fn old_settings_default_to_visible_cache_and_keep_opt_out() {
        let old: Settings = serde_json::from_str(r#"{"seconds":3}"#).unwrap();
        assert_eq!(serde_json::to_value(old).unwrap()["show_cache"], true);
        let hidden: Settings = serde_json::from_str(r#"{"show_cache":false}"#).unwrap();
        assert_eq!(serde_json::to_value(hidden).unwrap()["show_cache"], false);
    }
    #[test]
    fn title_links_preserve_id() {
        assert_eq!(
            pin_url("https://jp.pinterest.com/pin/山--123/").as_deref(),
            Some("https://www.pinterest.com/pin/123/")
        );
        for u in [
            "https://jp.pinterest.com.evil.test/pin/name--123/",
            "https://www.pinterest.com/pin/a/b--123/",
            "https://www.pinterest.com/pin/a--12a/",
            "https://www.pinterest.com/pin/a--123/more/",
        ] {
            assert!(pin_url(u).is_none());
        }
    }
    #[test]
    fn only_plain_pin_links_are_normalized() {
        assert_eq!(
            pin_url("http://www.pinterest.jp/pin/123456/?q=private").as_deref(),
            Some("https://www.pinterest.com/pin/123456/")
        );
        for s in [
            "https://pinterest.com.evil.test/pin/100/",
            "https://x@pinterest.com/pin/100/",
            "https://pinterest.com:888/pin/100/",
            "https://pinterest.com/pin/100/extra",
            "file:///pin/100",
            "https://pin.it/some",
        ] {
            assert!(pin_url(s).is_none(), "{s}");
        }
    }
    #[test]
    fn initial_seed_is_first_and_roam_changes_branch_earlier() {
        let seeds = vec![row(1, None), row(2, None)];
        let pool = vec![
            row(3, Some(1)),
            row(4, Some(1)),
            row(5, Some(2)),
            row(3, Some(2)),
        ];
        let order = |d| {
            route(&seeds, &pool, d)
                .into_iter()
                .map(|s| s.name.parse::<u8>().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(order(Direction::Deep), [1, 3, 4, 2, 5]);
        assert_eq!(order(Direction::Roam), [1, 3, 2, 5]);
    }
    #[test]
    fn balanced_takes_four_unique_related_rows() {
        let seeds = vec![row(1, None), row(2, None)];
        let pool = (3..10).map(|id| row(id, Some(1))).collect::<Vec<_>>();
        assert_eq!(route(&seeds, &pool, Direction::Balanced)[5].name, "2");
    }
}
