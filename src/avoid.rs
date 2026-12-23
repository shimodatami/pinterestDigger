use crate::history;
use pinterest_digger::{browser::HOME, gallery::Slide};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Write},
    path::PathBuf,
};

type Groups = HashMap<String, Vec<String>>;
// Context tags can support a specific match, but cannot establish a
// narrower subject by themselves (e.g. a beach is not a type of swimsuit).
fn context_cap(tag: &str) -> Option<f64> {
    match tag {
        "outdoor" | "outdoors" | "indoor" | "indoors" | "屋外" | "屋内" => Some(0.025),
        "woman" | "women" | "man" | "men" | "person" | "people" | "女性" | "男性" | "人物"
        | "beach" | "海岸" | "ビーチ" => Some(0.18),
        _ => None,
    }
}
pub fn detail_tag(s: &str) -> Option<&str> {
    s.strip_prefix("tag:").filter(|tag| {
        !matches!(
            *tag,
            "" | "photograph"
                | "photographs"
                | "photo"
                | "photos"
                | "photography"
                | "写真"
                | "実写"
                | "illustration"
                | "イラスト"
                | "絵"
                | "art"
                | "image"
                | "画像"
        )
    })
}
fn url(id: &str) -> String {
    format!("{HOME}pin/{id}/")
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub pin: String,
    pub image: Option<u64>,
    pub root: Option<String>,
}
#[derive(Default, Clone, Serialize, Deserialize)]
struct Log {
    entries: Vec<Entry>,
    #[serde(default)]
    saved: HashSet<String>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    exempt_tags: HashSet<String>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    paused_directions: HashSet<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    clip_v1: HashMap<String, Vec<i16>>,
}
#[derive(Default)]
pub struct Avoid {
    path: Option<PathBuf>,
    log: Log,
    pins: HashSet<String>,
    images: HashSet<u64>,
    penalties: HashMap<String, f64>,
    pub tags: Vec<(String, usize)>,
}
impl Avoid {
    pub fn open(root: Option<PathBuf>) -> io::Result<Self> {
        let Some(root) = root else {
            return Ok(Self::default());
        };
        let path = root.join("avoid.json");
        let log: Log = match fs::read(&path) {
            Ok(data) => serde_json::from_slice(&data)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Log::default(),
            Err(e) => return Err(e),
        };
        if log.entries.iter().any(|e| {
            !history::valid(&e.pin) || e.root.as_deref().is_some_and(|r| !history::valid(r))
        }) || log.saved.iter().any(|v| !history::valid(v))
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut a = Self {
            path: Some(path),
            log,
            ..Self::default()
        };
        a.index();
        Ok(a)
    }
    fn index(&mut self) {
        self.pins = self.log.entries.iter().map(|e| url(&e.pin)).collect();
        self.images = self.log.entries.iter().filter_map(|e| e.image).collect();
    }
    pub fn entries(&self) -> &[Entry] {
        &self.log.entries
    }
    pub fn paused(&self, anchor: &str) -> bool {
        self.log.paused_directions.contains(anchor)
    }
    pub fn samples(&self) -> &HashMap<String, Vec<i16>> {
        &self.log.clip_v1
    }
    pub fn keep_samples(
        &mut self,
        samples: HashMap<String, Vec<i16>>,
        groups: &Groups,
    ) -> io::Result<()> {
        if samples.is_empty() {
            return Ok(());
        }
        let mut log = self.log.clone();
        log.clip_v1.extend(samples);
        self.commit(log, groups)
    }
    pub fn exempt(&self, tag: &str) -> bool {
        self.log.exempt_tags.contains(tag)
    }

    pub fn set_paused(
        &mut self,
        keys: &[String],
        tag: bool,
        paused: bool,
        groups: &Groups,
    ) -> io::Result<()> {
        let mut log = self.log.clone();
        let set = if tag {
            &mut log.exempt_tags
        } else {
            &mut log.paused_directions
        };
        for key in keys {
            if paused {
                set.insert(key.clone());
            } else {
                set.remove(key);
            }
        }
        self.commit(log, groups)
    }
    pub fn pins(&self) -> &HashSet<String> {
        &self.pins
    }
    pub fn excludes(&self, s: &Slide) -> bool {
        s.pin.as_ref().is_some_and(|p| self.pins.contains(p))
            || (!self.images.is_empty()
                && history::content(s).is_some_and(|key| self.images.contains(&key)))
    }
    fn commit(&mut self, log: Log, groups: &Groups) -> io::Result<()> {
        let path = self.path.as_ref().ok_or(io::ErrorKind::NotFound)?;
        let tmp = path.with_extension(format!("{}.tmp", rand::random::<u64>()));
        let mut f = fs::File::create_new(&tmp)?;
        let result = (|| -> io::Result<()> {
            f.write_all(&serde_json::to_vec(&log)?)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result?;
        self.log = log;
        self.index();
        self.reweight(groups);
        Ok(())
    }
    pub fn add(&mut self, s: &Slide, groups: &Groups) -> io::Result<()> {
        let pin = history::id(s)
            .ok_or(io::ErrorKind::InvalidInput)?
            .to_owned();
        if self.excludes(s) {
            return Ok(());
        }
        let root = s
            .related_to
            .as_deref()
            .and_then(|p| p.strip_prefix(HOME))
            .and_then(|p| p.strip_prefix("pin/"))
            .and_then(|p| p.strip_suffix('/'))
            .filter(|r| history::valid(r) && *r != pin)
            .map(str::to_owned);
        let mut log = self.log.clone();
        log.entries.push(Entry {
            pin,
            root,
            image: history::content(s),
        });
        self.commit(log, groups)
    }
    pub fn remove(&mut self, index: usize, groups: &Groups) -> io::Result<()> {
        let mut log = self.log.clone();
        if index >= log.entries.len() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let entry = log.entries.remove(index);
        log.paused_directions.remove(&entry.pin);
        log.clip_v1.remove(&entry.pin);
        self.commit(log, groups)
    }
    pub fn saved(&mut self, pin: &str, groups: &Groups) -> io::Result<()> {
        let Some(id) = pin
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|p| history::valid(p))
        else {
            return Ok(());
        };
        let mut log = self.log.clone();
        if log.saved.insert(id.to_owned()) {
            self.commit(log, groups)?;
        }
        Ok(())
    }
    // Only score tags observed on one feedback example together. Never create a
    // fictitious combination by mixing tags from unrelated Avoid presses.
    pub fn reweight(&mut self, groups: &Groups) {
        self.penalties.clear();
        self.tags.clear();
        let mut counts = HashMap::<String, usize>::new();
        for t in &self.log.exempt_tags {
            counts.insert(t.clone(), 0);
        }
        if self.log.entries.is_empty() && counts.is_empty() {
            return;
        }

        let mut postings: HashMap<&str, HashSet<&str>> = HashMap::new();
        let mut positives: HashMap<&str, usize> = HashMap::new();
        for (pin, labels) in groups {
            let saved = pin
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .is_some_and(|id| self.log.saved.contains(id) && !self.pins.contains(pin));
            for tag in labels.iter().filter_map(|s| detail_tag(s)) {
                if postings.entry(tag).or_default().insert(pin) && saved {
                    *positives.entry(tag).or_default() += 1;
                }
            }
        }
        let mut examples = HashMap::<String, f64>::new();
        for e in &self.log.entries {
            let pin = url(&e.pin);
            let root = e.root.as_deref().map(url).unwrap_or_else(|| pin.clone());
            // Route provenance is evidence of proximity, NOT a label on a pin.
            *self.penalties.entry(root.clone()).or_default() += 4.0;
            let direct = groups
                .get(&pin)
                .is_some_and(|v| v.iter().any(|g| detail_tag(g).is_some()));
            if direct {
                *examples.entry(pin).or_default() += 1.0;
            } else if root != pin {
                *examples.entry(root).or_default() += 0.2;
            }
        }
        // Repeated background matches must not outweigh a shared specific detail.
        let mut context: HashMap<&str, f64> = HashMap::new();
        for (pin, strength) in examples {
            let Some(labels) = groups.get(&pin) else {
                continue;
            };
            let mut tags: Vec<_> = labels.iter().filter_map(|s| detail_tag(s)).collect();
            tags.sort_unstable_by_key(|t| (postings[t].len(), *t));
            tags.dedup();
            tags.truncate(16);
            for &tag in &tags {
                if postings[tag].len() < groups.len() {
                    *counts.entry(tag.to_owned()).or_default() += 1;
                }
            }
            tags.retain(|t| !self.exempt(t));
            let mut shared = HashMap::<&str, (f64, usize, bool)>::new();
            for tag in &tags {
                let docs = &postings[tag];
                let freq = docs.len() as f64;
                let idf = (((groups.len() + 1) as f64) / (freq + 1.0)).ln().min(5.0);
                // If the narrower concept almost always includes this label but
                // not vice versa, discount the umbrella label. Ignore singletons.
                let broad = tags.iter().any(|other| {
                    let subset = &postings[other];
                    context_cap(other).is_none()
                        && subset.len() >= 2
                        && subset.len() * 2 <= docs.len()
                        && subset.intersection(docs).count() * 5 >= subset.len() * 4
                });
                let context_limit = context_cap(tag);
                let cap = context_limit.unwrap_or(2.5);
                let w = (idf * 0.65).min(cap) * if broad { 0.5 } else { 1.0 }
                    / (1.0 + positives.get(tag).copied().unwrap_or(0) as f64);
                if w <= 0.0 {
                    continue;
                }
                for &candidate in docs {
                    let (score, count, specific) = shared.entry(candidate).or_default();
                    *specific |= context_limit.is_none() && !broad;
                    *score += w;
                    if w > 0.04 {
                        *count += 1;
                    }
                }
            }
            for (candidate, (sum, count, specific)) in shared {
                if !specific {
                    let previous = context.entry(candidate).or_default();
                    *previous = previous.max(sum.min(0.4) * strength.min(1.0));
                    continue;
                }
                let boost = 1.0 + count.saturating_sub(1).min(3) as f64;
                *self.penalties.entry(candidate.to_owned()).or_default() += strength * sum * boost;
            }
        }
        self.tags = counts.into_iter().collect();
        self.tags.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        for (candidate, score) in context {
            *self.penalties.entry(candidate.to_owned()).or_default() += score;
        }
        for score in self.penalties.values_mut() {
            *score = score.min(24.0);
        }
    }
    pub fn cost(&self, s: &Slide) -> f64 {
        let get = |pin: Option<&String>| {
            pin.and_then(|p| self.penalties.get(p))
                .copied()
                .unwrap_or_default()
        };
        1.0 + get(s.pin.as_ref()).max(get(s.related_to.as_ref()) * 0.5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinterest_digger::gallery::Source;
    fn slide(id: &str) -> Slide {
        Slide {
            pin: Some(url(id)),
            name: String::new(),
            related_to: None,
            source: Source::Eagle(id.to_owned()),
        }
    }
    fn tags() -> Groups {
        let mut groups = Groups::new();
        for (id, labels) in [
            ("1", "Photograph woman beach swimsuit bikini"),
            ("2", "photograph architecture"),
            ("3", "woman"),
            ("4", "swimsuit"),
            ("5", "bikini"),
            ("6", "woman beach swimsuit"),
            ("7", "swimsuit bikini"),
            ("8", "woman city"),
            ("9", "woman dance"),
            ("10", "woman art"),
            ("11", "swimsuit"),
            ("12", "woman"),
            ("13", "cloud"),
            ("14", "sky"),
        ] {
            groups.insert(
                url(id),
                labels
                    .split_whitespace()
                    .map(|l| format!("tag:{}", l.to_lowercase()))
                    .collect(),
            );
        }
        groups
    }
    #[test]
    fn exempt_one_tag_without_undoing_the_pin_or_other_tags() {
        let g = tags();
        let mut a = Avoid::default();
        a.log.entries.push(Entry {
            pin: "1".into(),
            image: None,
            root: None,
        });
        a.index();
        a.reweight(&g);
        assert!(a.cost(&slide("4")) > 1.0);
        // Release just the swimsuit signal, preserving the bikini match.
        assert!(a.tags.iter().any(|(t, _)| t == "swimsuit"));
        assert!(!a.tags.iter().any(|(t, _)| t == "photograph"));
        a.log.exempt_tags.insert("swimsuit".into());
        a.reweight(&g);
        assert_eq!(a.cost(&slide("4")), 1.0);
        assert!(a.cost(&slide("5")) > 1.0);
        assert!(a.excludes(&slide("1")));
    }
    #[test]
    fn cooccurrence_discounts_only_the_enclosing_tag() {
        let mut g = Groups::new();
        for n in 1..=12 {
            let mut labels = vec![];
            if n <= 6 {
                labels.push("tag:vehicles".into());
            }
            if n == 1 || n >= 8 {
                labels.push("tag:night".into());
            }
            if n <= 2 {
                labels.push("tag:truck".into());
            }
            g.insert(url(&n.to_string()), labels);
        }
        let mut a = Avoid::default();
        a.log.entries.push(Entry {
            pin: "1".into(),
            root: None,
            image: None,
        });
        a.reweight(&g);
        // Equal frequency, but truck implies vehicles and does not imply night.
        assert!(a.cost(&slide("3")) < a.cost(&slide("8")));
        assert!(a.cost(&slide("2")) > a.cost(&slide("8")));
    }

    #[test]
    fn cached_alias_and_route_feedback_survive_reopen_and_undo() {
        let root = std::env::temp_dir().join(format!("pd-feedback-{}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let g = tags();
        let mut s = slide("99");
        s.related_to = Some(url("1"));
        s.source = Source::Local("aaaa-0123456789abcdef.png".into());
        let mut alias = slide("98");
        alias.source = Source::Local("bbbb-0123456789abcdef.jpg".into());
        let mut a = Avoid::open(Some(root.clone())).unwrap();
        a.add(&s, &g).unwrap();
        a.add(&alias, &g).unwrap();
        let mut a = Avoid::open(Some(root.clone())).unwrap();
        a.reweight(&g);
        assert_eq!(a.entries().len(), 1);
        assert!(a.excludes(&alias) && a.excludes(&slide("99")));
        assert!(!a.excludes(&slide("1")));
        assert!(a.cost(&slide("1")) > a.cost(&slide("4")));
        assert!(a.cost(&slide("4")) > 1.0);
        assert_eq!(a.cost(&slide("2")), 1.0);
        let before = a.cost(&slide("3"));
        a.saved(&url("8"), &g).unwrap();
        assert!(a.cost(&slide("3")) < before);
        a.remove(0, &g).unwrap();
        assert_eq!(a.cost(&slide("1")), 1.0);
        assert!(!Avoid::open(Some(root.clone())).unwrap().excludes(&alias));
        fs::remove_file(root.join("avoid.json")).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn repeated_avoids_do_not_turn_broad_tags_into_a_ban() {
        let mut g = tags();
        let mut a = Avoid::default();
        for n in 20..50 {
            let pin = n.to_string();
            g.insert(
                url(&pin),
                vec![
                    "tag:woman".into(),
                    "tag:beach".into(),
                    "tag:swimsuit".into(),
                ],
            );
            a.log.entries.push(Entry {
                pin,
                image: None,
                root: None,
            });
        }
        g.insert(url("51"), vec!["tag:woman".into(), "tag:beach".into()]);
        a.reweight(&g);
        assert!(a.cost(&slide("3")) < 1.2);
        assert!(a.cost(&slide("51")) < 1.5);
        assert!(a.cost(&slide("6")) > a.cost(&slide("51")));
    }

    #[test]
    fn avoid_is_narrow_and_strengthens_shared_details() {
        let g = tags();
        let mut a = Avoid::default();
        let entry = |n: &str| Entry {
            pin: n.into(),
            image: None,
            root: None,
        };
        a.log.entries.push(entry("1"));
        a.reweight(&g);
        let cost = |id| a.cost(&slide(id));
        assert_eq!(cost("2"), 1.0);
        assert!(cost("3") > 1.0 && cost("3") < cost("4") && cost("4") < cost("5"));
        assert!(cost("6") > cost("5"));
        let first = cost("4");
        let general = cost("3");
        a.log.entries.push(entry("7"));
        a.reweight(&g);
        assert!(a.cost(&slide("4")) > first);
        assert_eq!(a.cost(&slide("3")), general);
        a.log.saved.insert("8".into());
        a.reweight(&g);
        assert!(a.cost(&slide("3")) < general && a.cost(&slide("4")) > first);
    }
}
