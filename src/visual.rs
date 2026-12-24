use crate::{avoid::Avoid, history};
use pinterest_digger::gallery::{Slide, Source};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    sync::{LazyLock, mpsc},
};

const DIM: usize = 512;
type Vector = Vec<f32>;
fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
fn unit(mut v: Vector) -> Option<Vector> {
    let n = dot(&v, &v).sqrt();
    if v.len() != DIM || !n.is_finite() || n < 1e-6 {
        return None;
    }
    for f in &mut v {
        *f /= n;
    }
    Some(v)
}
#[cfg(windows)]
unsafe extern "C" {
    fn pd_encode(bytes: *const u8, len: usize, pixels: *mut f32, result: *mut f32) -> i32;
}
#[cfg(windows)]
fn infer(path: &Path) -> Result<Option<Vector>, ()> {
    let Ok(img) = crate::decode_local(path.to_owned()) else {
        return Ok(None);
    };
    // Crop before resizing to bound allocations on panoramic images.
    let (w, h) = (img.width(), img.height());
    let n = w.min(h);
    let rgb = img
        .crop_imm((w - n) / 2, (h - n) / 2, n, n)
        .resize_exact(224, 224, image::imageops::FilterType::CatmullRom)
        .into_rgb8();
    let mut input = vec![0f32; 3 * 224 * 224];
    for (i, p) in rgb.pixels().enumerate() {
        for k in 0..3 {
            input[k * 224 * 224 + i] = (p[k] as f32 / 255.
                - [0.48145466, 0.4578275, 0.40821073][k])
                / [0.26862954, 0.26130258, 0.27577711][k];
        }
    }
    encode(input)
}
#[cfg(windows)]
fn encode(mut input: Vec<f32>) -> Result<Option<Vector>, ()> {
    assert_eq!(input.len(), 3 * 224 * 224);
    let mut output = vec![0f32; DIM];
    static NET: &[u8] = include_bytes!("../assets/clip-v1.onnx");
    // SAFETY: immutable embedded model lives for the session; native Run is synchronous
    // with tensors backed by these fixed-size contiguous f32 buffers.
    match unsafe {
        pd_encode(
            NET.as_ptr(),
            NET.len(),
            input.as_mut_ptr(),
            output.as_mut_ptr(),
        )
    } {
        1 => Ok(unit(output)),
        _ => Err(()),
    }
}
#[cfg(not(windows))]
fn infer(_: &Path) -> Result<Option<Vector>, ()> {
    Err(())
}

pub fn probe() -> bool {
    #[cfg(windows)]
    {
        encode(vec![0.; 3 * 224 * 224]).is_ok_and(|v| v.is_some())
    }
    #[cfg(not(windows))]
    {
        false
    }
}
fn packed(v: &[f32]) -> Vec<i16> {
    v.iter().map(|f| (f * 10000.).round() as i16).collect()
}
fn unpack(v: &[i16]) -> Option<Vector> {
    unit(v.iter().map(|&n| n as f32).collect())
}
type Anchor = (String, String, String, Vector);
static ANCHORS: LazyLock<Vec<Anchor>> = LazyLock::new(|| {
    let rows: Vec<(String, String, String, Vec<i16>)> =
        serde_json::from_str(include_str!("../assets/subjects.json"))
            .expect("built-in CLIP prompts");
    rows.into_iter()
        .map(|(key, group, detail, v)| (key, group, detail, unpack(&v).unwrap()))
        .collect()
});
// Use anchor IDs, never the display string. Uncertain assignments cannot
// teach a rule or hard-block a picture. No medium or broad people category
// can become a subject ban, even after many Avoid presses.
#[derive(Clone, Copy)]
struct Subject {
    id: &'static str,
    name: &'static str,
    confident: bool,
}
fn subject(v: &[f32]) -> Option<Subject> {
    let ranks = ranked(v);
    let (best, (id, name, _, _)) = *ranks.first()?;
    if best < 0.18 || id == "other" {
        return None;
    }
    let confident = ranks.iter().all(|(s, a)| a.0 == *id || best - *s >= 0.009);
    Some(Subject {
        id,
        name,
        confident,
    })
}
fn specific(id: &str) -> bool {
    matches!(
        id,
        "auto"
            | "formal"
            | "bike"
            | "cycle"
            | "rail"
            | "flight"
            | "boat"
            | "wedding"
            | "swim"
            | "food"
    )
}
struct SubjectRule {
    id: &'static str,
    name: &'static str,
    count: usize,
    paused: bool,
}
fn subject_rules(
    topics: &[Topic],
    a: &Avoid,
    extra: &HashMap<String, Vec<i16>>,
) -> Vec<SubjectRule> {
    let mut votes = HashMap::new();
    for t in topics.iter().filter(|t| !t.paused) {
        for pin in &t.members {
            let Some(s) = a
                .samples()
                .get(pin)
                .or_else(|| extra.get(pin))
                .and_then(|data| unpack(data))
                .and_then(|v| subject(&v))
                .filter(|s| s.confident && specific(s.id))
            else {
                continue;
            };
            let (count, groups) = votes.entry((s.id, s.name)).or_insert((0, HashSet::new()));
            *count += 1;
            groups.insert(&t.key);
        }
    }
    let mut rules = Vec::new();
    for ((id, name), (count, groups)) in votes {
        if count >= 5 && groups.len() >= 2 {
            rules.push(SubjectRule {
                id,
                name,
                count,
                paused: a.paused(&format!("subject:{id}")),
            });
        }
    }
    rules.sort_by_key(|r| (std::cmp::Reverse(r.count), r.id));
    rules
}

fn ranked(center: &[f32]) -> Vec<(f32, &'static Anchor)> {
    let mut ranks = ANCHORS
        .iter()
        .map(|item| (dot(center, &item.3), item))
        .collect::<Vec<_>>();
    ranks.sort_by(|a, b| b.0.total_cmp(&a.0));
    ranks
}
fn describe(center: &[f32]) -> String {
    let ranks = ranked(center);
    let (score, first) = ranks[0];
    if score < 0.18 || first.0 == "other" {
        return "Unidentified subject".into();
    }
    if let Some((second, next)) = ranks.iter().find(|(_, a)| a.0 != first.0 && a.0 != "other")
        && score - second < 0.009
    {
        return format!("{} / {} ?", first.1, next.1);
    }
    format!("{} · {}", first.1, first.2)
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Tier {
    Normal,
    Reserve,
    Blocked,
}

#[derive(Clone, Copy)]
struct Rating {
    cost: f64,
    tier: Tier,
    subject: Option<Subject>,
}
impl Rating {
    const NEUTRAL: Self = Self {
        cost: 1.,
        tier: Tier::Normal,
        subject: None,
    };
}

pub struct Topic {
    pub key: String,
    members: Vec<String>,
    pub title: String,
    pub paused: bool,
    center: Vector,
    sum: Vector,
}
impl Topic {
    pub fn count(&self) -> usize {
        self.members.len()
    }

    fn rate(&self, v: &[f32]) -> Rating {
        if self.paused {
            return Rating::NEUTRAL;
        }
        // One example is only a near-neighbour hint. Require agreement before
        // lowering the floor. Never add many weak votes into one broad penalty.
        let (floor, peak) = match self.count() {
            // Solid but differently coloured images can score above 0.91.
            // Keep a lone press close to a duplicate until there is corroboration.
            1 => (0.94, 3.),
            2 => (0.69, 11.),
            _ => (0.665, 24.),
        };
        let span = if self.count() == 1 { 0.06 } else { 0.17 };
        let similarity = dot(&self.center, v);
        let confidence = ((similarity - floor) / span).clamp(0., 1.);
        // A normalized two-image center can look much closer than either
        // member. Compare the actual mean cosine before withholding anything.
        let loose_pair = self.count() == 2 && dot(&self.sum, v) * 0.5 < 0.76;
        let tier = if self.count() >= 3 && similarity >= 0.78 {
            Tier::Blocked
        } else if (self.count() >= 3 && similarity >= 0.72) || (self.count() == 2 && !loose_pair) {
            Tier::Reserve
        } else {
            Tier::Normal
        };
        let penalty = peak * confidence as f64;
        Rating {
            cost: 1.
                + if loose_pair {
                    penalty.min(0.8)
                } else {
                    penalty
                },
            tier,
            subject: None,
        }
    }
}
fn clusters(a: &Avoid, extra: &HashMap<String, Vec<i16>>) -> Vec<Topic> {
    let mut topics: Vec<Topic> = Vec::new();
    // Replay in press order, never in worker-completion or HashMap order.
    for entry in a.entries() {
        let Some(v) = a
            .samples()
            .get(&entry.pin)
            .or_else(|| extra.get(&entry.pin))
            .and_then(|p| unpack(p))
        else {
            continue;
        };
        let closest = topics
            .iter_mut()
            .map(|t| (dot(&t.center, &v), t))
            .max_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((similarity, t)) = closest
            && similarity >= 0.69
        {
            for (f, x) in t.sum.iter_mut().zip(v) {
                *f += x;
            }
            t.members.push(entry.pin.clone());
            t.center = unit(t.sum.clone()).unwrap();
        } else {
            topics.push(Topic {
                key: entry.pin.clone(),
                paused: a.paused(&entry.pin),
                members: vec![entry.pin.clone()],
                title: String::new(),
                sum: v.clone(),
                center: v,
            });
        }
    }
    for t in &mut topics {
        t.title = describe(&t.center);
    }
    topics.sort_by_key(|t| std::cmp::Reverse(t.count()));
    topics
}

#[derive(Default)]
pub struct Visual {
    pub directions: Vec<Topic>,
    vectors: HashMap<u64, Vector>,
    ratings: HashMap<u64, Rating>,
    seeds: HashMap<String, (Vector, Rating)>,
    rules: Vec<SubjectRule>,
    pub extra: HashMap<String, Vec<i16>>,
    worker: Option<Worker>,
    queued: HashSet<JobKey>,
    finished: HashSet<JobKey>,
    pub unavailable: bool,
}
pub struct Summary {
    pub title: String,
    pub total: usize,
    pub active: usize,
    pub keys: Vec<String>,
    largest: usize,
}
impl Summary {
    pub fn strength(&self) -> &'static str {
        if self.active == 0 {
            return "Off";
        }
        if self.active < self.total {
            return "Partial";
        }
        match self.largest {
            1 => "Weak",
            2 => "Medium",
            _ => "Strong",
        }
    }
}
impl Visual {
    // A shared display title never merges independent visual centers.
    pub fn summary(&self) -> Vec<Summary> {
        let mut index = HashMap::new();
        let mut rows: Vec<Summary> = Vec::new();
        for d in &self.directions {
            let pos = *index.entry(&d.title).or_insert_with(|| {
                rows.push(Summary {
                    title: d.title.clone(),
                    total: 0,
                    active: 0,
                    keys: Vec::new(),
                    largest: 0,
                });
                rows.len() - 1
            });
            let row = &mut rows[pos];
            row.total += d.count();
            row.keys.push(d.key.clone());
            if !d.paused {
                row.active += d.count();
                row.largest = row.largest.max(d.count());
            }
        }
        rows.sort_by_key(|r| std::cmp::Reverse(r.total));
        let mut subjects = self
            .rules
            .iter()
            .map(|rule| Summary {
                title: format!("{} · Whole subject", rule.name),
                keys: vec![format!("subject:{}", rule.id)],
                total: rule.count,
                active: if rule.paused { 0 } else { rule.count },
                largest: rule.count,
            })
            .collect::<Vec<_>>();
        subjects.extend(rows);
        subjects
    }
    // Report the original assignment, not a second nearest-centre guess.
    pub fn history_title(&self, pin: &str) -> String {
        self.directions
            .iter()
            .find(|t| t.members.iter().any(|s| s == pin))
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "No image data".into())
    }
    pub fn rebuild(&mut self, a: &Avoid) {
        self.extra.retain(|id, _| {
            a.entries().iter().any(|e| &e.pin == id) && !a.samples().contains_key(id)
        });
        self.directions = clusters(a, &self.extra);
        self.rules = subject_rules(&self.directions, a, &self.extra);
        // Reuse image classifications; only the feedback changed.
        for (id, r) in &mut self.ratings {
            *r = Self::evaluate(&self.directions, &self.rules, &self.vectors[id], r.subject);
        }
        for (v, r) in self.seeds.values_mut() {
            *r = Self::evaluate(&self.directions, &self.rules, v, r.subject);
        }
    }
    fn evaluate(
        topics: &[Topic],
        rules: &[SubjectRule],
        v: &[f32],
        prediction: Option<Subject>,
    ) -> Rating {
        let mut result = Rating {
            subject: prediction,
            ..Rating::NEUTRAL
        };
        for d in topics {
            let r = d.rate(v);
            result.tier = result.tier.max(r.tier);
            result.cost = result.cost.max(r.cost);
        }
        if let Some(s) = prediction
            && rules.iter().any(|r| !r.paused && r.id == s.id)
        {
            result.tier = result.tier.max(if s.confident {
                Tier::Blocked
            } else {
                Tier::Reserve
            });
        }
        result
    }
    fn rate(&self, v: &[f32]) -> Rating {
        Self::evaluate(&self.directions, &self.rules, v, subject(v))
    }
    #[cfg(test)]
    fn score(&self, v: &[f32]) -> f64 {
        self.rate(v).cost
    }
    fn rating(&self, s: &Slide) -> Rating {
        if matches!(s.source, Source::Eagle(_)) {
            return history::id(s)
                .and_then(|pin| self.seeds.get(pin))
                .map_or(Rating::NEUTRAL, |(_, r)| *r);
        }
        history::content(s)
            .and_then(|k| self.ratings.get(&k).copied())
            .unwrap_or(Rating::NEUTRAL)
    }
    pub fn cost(&self, s: &Slide) -> f64 {
        self.rating(s).cost
    }
    pub fn tier(&self, s: &Slide) -> Tier {
        self.rating(s).tier
    }
    pub fn subject_id(&self, s: &Slide) -> Option<&'static str> {
        self.rating(s).subject.filter(|s| s.confident).map(|s| s.id)
    }
    pub fn status(&self, a: &Avoid) -> String {
        let used: usize = self.directions.iter().map(|d| d.count()).sum();
        let total = a.entries().len();
        if self.unavailable {
            return format!("Analysis unavailable · {used}/{total} saved");
        }
        if total == 0 {
            return "No Avoid history yet".into();
        }
        if !self.queued.is_empty() {
            return format!("Analyzing {used}/{total} · {} left", self.queued.len());
        }
        if total > used {
            return format!(
                "Analyzed {used}/{total} · {} missing or unreadable",
                total - used
            );
        }
        format!("Analyzed {used}/{total}")
    }
    pub fn queue(&mut self, s: &Slide, priority: bool) {
        if let (Source::Local(path), Some(key)) = (&s.source, history::content(s)) {
            self.send(JobKey::Cache(key), Input::File(path.to_owned()), priority);
        }
    }
    // Resolve only selected starts, never scan the entire Eagle library.
    pub fn screen_seed(&mut self, s: &Slide, eagle: &crate::Eagle) -> bool {
        let (Source::Eagle(id), Some(pin)) = (&s.source, history::id(s)) else {
            return false;
        };
        if self.unavailable
            || (!self.rules.iter().any(|r| !r.paused)
                && !self.directions.iter().any(|d| !d.paused && d.count() >= 2))
        {
            return false;
        }
        let key = JobKey::Eagle(pin.to_owned());
        if !self.queued.contains(&key) {
            self.send(key.clone(), Input::Seed(eagle.clone(), id.clone()), true);
        }
        self.queued.contains(&key)
    }
    pub fn eagle(&mut self, pin: String, path: &Path) {
        // A seed can be avoided again after Undo; do not reuse the completed job.
        self.finished.remove(&JobKey::Eagle(pin.clone()));
        self.send(JobKey::Eagle(pin), Input::File(path.to_owned()), true)
    }
    fn send(&mut self, key: JobKey, input: Input, priority: bool) {
        if self.unavailable || self.finished.contains(&key) {
            return;
        }
        if self.queued.insert(key.clone()) || priority {
            let w = self.worker.get_or_insert_with(Worker::start);
            if w.send.send((key, input, priority)).is_err() {
                self.unavailable = true;
                self.queued.clear();
            }
        }
    }
    pub fn working(&self) -> bool {
        !self.queued.is_empty()
    }
    pub fn pending(&self, s: &Slide) -> bool {
        history::content(s).is_some_and(|k| self.queued.contains(&JobKey::Cache(k)))
    }
    pub fn feedback_pending(&self, a: &Avoid) -> bool {
        a.entries().iter().any(|e| {
            !a.samples().contains_key(&e.pin)
                && e.image.map_or_else(
                    || self.queued.contains(&JobKey::Eagle(e.pin.clone())),
                    |k| self.queued.contains(&JobKey::Cache(k)),
                )
        })
    }
    pub fn collect(&mut self, a: &Avoid) -> bool {
        let mut changed = false;
        if let Some(w) = &self.worker {
            for _ in 0..256 {
                let (key, result) = match w.receive.try_recv() {
                    Ok(data) => data,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(_) => {
                        changed |= !self.queued.is_empty();
                        self.unavailable = true;
                        self.queued.clear();
                        break;
                    }
                };
                self.queued.remove(&key);
                self.finished.insert(key.clone());
                changed = true;
                match result {
                    Ok(Some(v)) => match key {
                        JobKey::Cache(id) => {
                            self.ratings.insert(id, self.rate(&v));
                            self.vectors.insert(id, v);
                        }
                        JobKey::Eagle(pin) => {
                            if a.entries().iter().any(|e| e.pin == pin) {
                                self.extra.insert(pin.clone(), packed(&v));
                            }
                            let rating = self.rate(&v);
                            self.seeds.insert(pin, (v, rating));
                        }
                    },
                    Err(()) => {
                        self.unavailable = true;
                        self.queued.clear();
                        break;
                    }
                    _ => {}
                }
            }
        }
        changed
    }
    pub fn gather(&mut self, a: &Avoid) {
        for e in a.entries() {
            if !a.samples().contains_key(&e.pin)
                && let Some(v) = e.image.and_then(|k| self.vectors.get(&k))
            {
                self.extra.entry(e.pin.clone()).or_insert_with(|| packed(v));
            }
        }
    }
}

#[derive(Hash, PartialEq, Eq, Clone)]
enum JobKey {
    Cache(u64),
    Eagle(String),
}
enum Input {
    File(PathBuf),
    Seed(crate::Eagle, String),
}
type Job = (JobKey, Input, bool);
struct Worker {
    send: mpsc::Sender<Job>,
    receive: mpsc::Receiver<(JobKey, Result<Option<Vector>, ()>)>,
}
impl Worker {
    fn start() -> Self {
        let (send, jobs) = mpsc::channel::<Job>();
        let (done, receive) = mpsc::channel();
        std::thread::spawn(move || {
            let mut waiting = std::collections::VecDeque::new();
            let mut seen = HashSet::new();
            loop {
                if waiting.is_empty() {
                    let Ok(job) = jobs.recv() else { break };
                    waiting.push_back(job);
                }
                for job in jobs.try_iter() {
                    if job.2 {
                        waiting.push_front(job)
                    } else {
                        waiting.push_back(job)
                    }
                }
                let Some((key, path, _)) = waiting.pop_front() else {
                    continue;
                };
                if matches!(key, JobKey::Cache(_)) && !seen.insert(key.clone()) {
                    continue;
                }
                let result = match path {
                    Input::File(p) if matches!(key, JobKey::Cache(_)) => cached(&p),
                    Input::File(p) => infer(&p),
                    Input::Seed(eagle, id) => eagle.image_path(&id).map_or(Ok(None), |p| infer(&p)),
                };
                let fatal = result.is_err();
                if done.send((key, result)).is_err() || fatal {
                    break;
                }
            }
        });
        Self { send, receive }
    }
}
fn cached(path: &Path) -> Result<Option<Vector>, ()> {
    let Some(dir) = path.parent().and_then(Path::parent) else {
        return Ok(None);
    };
    let sources = dir.join("cache-sources");
    if ![dir, &dir.join("cache-hd"), &sources]
        .into_iter()
        .all(crate::retention::directory)
        || !crate::retention::managed(path)
        || !std::fs::symlink_metadata(path)
            .is_ok_and(|m| m.is_file() && crate::retention::plain(&m))
    {
        return Ok(None);
    }
    let file = sources
        .join(path.file_name().unwrap())
        .with_extension("clip1");
    if std::fs::symlink_metadata(&file)
        .is_ok_and(|m| m.is_file() && crate::retention::plain(&m) && m.len() == (DIM * 2) as u64)
        && let Ok(buf) = std::fs::read(&file)
        && let Some(v) = unpack(
            &buf.chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]))
                .collect::<Vec<_>>(),
        )
    {
        return Ok(Some(v));
    }
    let v = infer(path)?;
    if let Some(vec) = &v
        && path.exists()
        && let Ok(mut out) = std::fs::File::create_new(file)
    {
        let _ = out.write_all(
            &packed(vec)
                .into_iter()
                .flat_map(i16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
    }
    Ok(v)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Opt-in local read-only evaluation, no network, no file writes"]
    fn measure_local_directions() {
        let dir = PathBuf::from(std::env::var_os("PD_EVAL_PROFILE").unwrap());
        let a = Avoid::open(Some(dir.clone())).unwrap();
        let mut vis = Visual::default();
        let mut rows = std::fs::read_dir(dir.join("cache-hd"))
            .unwrap()
            .flatten()
            .filter_map(|item| {
                let path = item.path();
                if !crate::retention::managed(&path)
                    || !crate::retention::plain(&item.metadata().ok()?)
                {
                    return None;
                }
                let slide = pinterest_digger::browser::cached_slide(&path)?;
                Some((!a.excludes(&slide), history::content(&slide)?, path))
            })
            .collect::<Vec<_>>();
        rows.sort();
        let mut counts = [0usize; 3];
        let mut logits = [0f64; 3];
        let mut hits = [0usize; 3];
        let mut built = false;
        for (other, key, path) in rows {
            if other && !built {
                vis.gather(&a);
                vis.rebuild(&a);
                built = true;
                for t in &vis.directions {
                    println!("topic {} {}", t.count(), t.title);
                }
                println!("{}", vis.status(&a));
                assert!(!vis.directions.is_empty());
            }
            let Some(vec) = infer(&path).unwrap() else {
                continue;
            };
            if !other {
                vis.vectors.insert(key, vec);
                continue;
            }
            let nearest = ANCHORS
                .iter()
                .max_by(|a, b| dot(&vec, &a.3).total_cmp(&dot(&vec, &b.3)))
                .unwrap();
            let i = match nearest.0.as_str() {
                "auto" => 0,
                "formal" => 1,
                _ => 2,
            };
            let c = vis.score(&vec);
            counts[i] += 1;
            hits[i] += usize::from(c > 1.);
            logits[i] += 1. / c;
            if counts.iter().sum::<usize>() == 500 {
                break;
            }
        }
        println!(
            "sample by predicted auto/formal/other: {counts:?}, downranked {hits:?}, sum of weights {logits:?}"
        );
    }
    #[test]
    #[ignore = "Read-only local comparison of cached vectors; aggregate output only"]
    fn measure_saved_filter() {
        let dir = PathBuf::from(std::env::var_os("PD_EVAL_PROFILE").unwrap());
        let a = Avoid::open(Some(dir.clone())).unwrap();
        let mut vis = Visual::default();
        vis.rebuild(&a);
        let mut counts = [[0u32; 3]; 2];
        let mut by_key = HashMap::new();
        for entry in std::fs::read_dir(dir.join("cache-hd")).unwrap().flatten() {
            let path = entry.path();
            if !crate::retention::managed(&path)
                || !entry.metadata().is_ok_and(|m| crate::retention::plain(&m))
            {
                continue;
            }
            let Some(s) = pinterest_digger::browser::cached_slide(&path) else {
                continue;
            };
            let file = dir
                .join("cache-sources")
                .join(path.file_name().unwrap())
                .with_extension("clip1");
            if !std::fs::symlink_metadata(&file)
                .is_ok_and(|m| m.is_file() && crate::retention::plain(&m) && m.len() == 1024)
            {
                continue;
            }
            let data = std::fs::read(file).unwrap();
            let Some(vec) = unpack(
                &data
                    .chunks_exact(2)
                    .map(|b| i16::from_le_bytes([b[0], b[1]]))
                    .collect::<Vec<_>>(),
            ) else {
                continue;
            };
            let car = ranked(&vec)[0].1.0 == "auto";
            let rating = vis.rate(&vec);
            let class = match rating.tier {
                Tier::Normal => 0,
                Tier::Reserve => 1,
                Tier::Blocked => 2,
            };
            by_key.insert(history::content(&s).unwrap(), (car, class));
            if !a.excludes(&s) {
                counts[usize::from(car)][class] += 1;
            }
        }
        let log = std::fs::read_to_string(dir.join("view-history.jsonl")).unwrap();
        let mut recent = [0u32; 3];
        for row in log.lines().rev().take(500) {
            if let Ok((_, Some(key), _)) = serde_json::from_str::<(String, Option<u64>, bool)>(row)
                && let Some((true, class)) = by_key.get(&key)
            {
                recent[*class] += 1;
            }
        }
        println!(
            "Normal/reserve/blocked: non-car and car estimates (excluding exact): {counts:?}; last 500 car views (visual filter only) {recent:?}; car rule {:?}",
            vis.rules
                .iter()
                .find(|r| r.id == "auto")
                .map(|r| (r.count, !r.paused))
        );
        assert!(!by_key.is_empty());
    }
    #[test]
    fn tiers_require_both_repetition_and_similarity() {
        let mut d = Topic {
            key: "10".into(),
            members: vec!["10".into()],
            title: String::new(),
            paused: false,
            center: vec![1., 0.],
            sum: vec![],
        };
        let vote = |d: &Topic, s: f32| d.rate(&[s, (1. - s * s).sqrt()]).tier;
        assert_eq!(vote(&d, 1.), Tier::Normal);
        d.members.push("20".into());
        d.sum = vec![1.84, 0.];
        // A common center can match thousands of images even when the two
        // examples are only loosely related to the candidate individually.
        assert_eq!(vote(&d, 0.79), Tier::Normal);
        assert_eq!(vote(&d, 0.99), Tier::Reserve);
        d.members.push("30".into());
        assert_eq!(vote(&d, 0.71), Tier::Normal);
        assert_eq!(vote(&d, 0.75), Tier::Reserve);
        assert_eq!(vote(&d, 0.8), Tier::Blocked);
        d.paused = true;
        assert_eq!(vote(&d, 1.), Tier::Normal);
    }
    #[test]
    fn identical_labels_share_controls_not_scoring() {
        let mut visual = Visual::default();
        for (key, paused, n) in [("10", true, 4), ("20", false, 1), ("30", false, 2)] {
            let mut v = vec![0.; DIM];
            v[visual.directions.len()] = 1.;
            visual.directions.push(Topic {
                key: key.into(),
                members: vec![key.to_owned(); n],
                title: "Cars · Sports cars".into(),
                paused,
                center: v.clone(),
                sum: v,
            });
        }
        let rows = visual.summary();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.total, 7);
        assert_eq!(row.active, 3);
        assert_eq!(row.strength(), "Partial");
        assert_eq!(row.keys.len(), 3);
        assert_eq!(visual.score(&visual.directions[0].center), 1.);
        assert_eq!(visual.score(&visual.directions[1].center), 4.);
        visual.directions[0].paused = false;
        assert_eq!(visual.summary()[0].strength(), "Strong");
    }
    #[test]
    fn subject_votes_need_variety_and_exclude_broad_people_labels() {
        assert!(!specific("portrait") && !specific("crowd") && !specific("other"));
        let mut extra = HashMap::new();
        let mut groups = Vec::new();
        let a = Avoid::default();
        for i in 0..2 {
            let members = (0..3).map(|k| format!("{i}{k}")).collect::<Vec<_>>();
            for id in &members {
                extra.insert(id.clone(), packed(&ANCHORS[i].3));
            }
            groups.push(Topic {
                key: members[0].clone(),
                members,
                title: String::new(),
                paused: false,
                sum: vec![],
                center: vec![],
            });
        }
        let rules = subject_rules(&groups, &a, &extra);
        assert_eq!(rules.len(), 1);
        assert_eq!(
            Visual::evaluate(&[], &rules, &ANCHORS[3].3, subject(&ANCHORS[3].3)).tier,
            Tier::Blocked
        );
        let mut uncertain = subject(&ANCHORS[0].3).unwrap();
        uncertain.confident = false;
        assert_eq!(
            Visual::evaluate(&[], &rules, &[], Some(uncertain)).tier,
            Tier::Reserve
        );
        groups[0].paused = true;
        assert!(subject_rules(&groups, &a, &extra).is_empty());
        groups[0].paused = false;
        groups[0].members.truncate(1);
        assert!(subject_rules(&groups, &a, &extra).is_empty());
    }
    #[test]
    fn history_names_the_scored_direction_for_every_member() {
        let dir = std::env::temp_dir().join(format!("pd-names-{}", rand::random::<u64>()));
        std::fs::create_dir(&dir).unwrap();
        let mut a = Avoid::open(Some(dir.clone())).unwrap();
        let mut samples = HashMap::new();
        for id in 1..=4 {
            a.add(&crate::demo_slide(id, None), &HashMap::new())
                .unwrap();
            if id < 4 {
                samples.insert(id.to_string(), packed(&ANCHORS[0].3));
            }
        }
        a.keep_samples(samples, &HashMap::new()).unwrap();
        let mut visual = Visual::default();
        visual.rebuild(&a);
        assert_eq!(visual.directions.len(), 1);
        for id in ["1", "2", "3"] {
            assert_eq!(visual.history_title(id), "Cars · Sports cars");
        }
        assert_eq!(visual.history_title("4"), "No image data");
        std::fs::remove_file(dir.join("avoid.json")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn pause_a_centroid_not_its_individual_pins() {
        let dir = std::env::temp_dir().join(format!("pd-dir-{}", rand::random::<u64>()));
        std::fs::create_dir(&dir).unwrap();
        let load = || Avoid::open(Some(dir.clone())).unwrap();
        let mut a = load();
        let g = HashMap::new();
        let mut features = HashMap::new();
        for (id, axis) in [(1, 0), (2, 0), (3, 1)] {
            a.add(&crate::demo_slide(id, None), &g).unwrap();
            let mut vec = vec![0i16; DIM];
            vec[axis] = 9000;
            vec[id as usize + 2] = 3000;
            features.insert(id.to_string(), vec);
        }
        a.keep_samples(features, &g).unwrap();
        let mut views = Visual::default();
        views.rebuild(&a);
        assert_eq!(views.directions.len(), 2);
        let one = &views
            .directions
            .iter()
            .find(|d| d.count() == 1)
            .unwrap()
            .center;
        let mut related = one.iter().map(|v| 0.917 * v).collect::<Vec<_>>();
        related[40] = (1. - 0.917f32.powi(2)).sqrt();
        assert_eq!(views.score(&related), 1.);
        let mut sample = vec![0.; DIM];
        sample[0] = 0.79;
        sample[40] = 0.61;
        // The old midpoint match now receives a hint, not a veto.
        assert_eq!(views.rate(&sample).tier, Tier::Normal);
        assert!((1.0..2.0).contains(&views.score(&sample)));
        sample[0] = 0.86;
        sample[40] = (1.0 - sample[0].powi(2)).sqrt();
        assert_eq!(views.rate(&sample).tier, Tier::Reserve);
        assert!(views.score(&sample) > 4.);
        assert!(!crate::accepts(views.score(&sample), 0.5));
        let key = views
            .directions
            .iter()
            .find(|d| d.count() == 2)
            .unwrap()
            .key
            .clone();
        a.set_paused(std::slice::from_ref(&key), false, true, &g)
            .unwrap();
        a = load();
        views.rebuild(&a);
        assert_eq!(views.score(&sample), 1.);
        assert!(crate::accepts(views.score(&sample), 0.5));
        assert!(
            views.score(
                &views
                    .directions
                    .iter()
                    .find(|d| d.count() == 1)
                    .unwrap()
                    .center
            ) > 1.
        );
        for id in 1..=3 {
            assert!(a.excludes(&crate::demo_slide(id, None)));
        }
        a.set_paused(std::slice::from_ref(&key), false, false, &g)
            .unwrap();
        views.rebuild(&load());
        assert!(views.score(&sample) > 4.);
        std::fs::remove_file(dir.join("avoid.json")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn route_limits_turn_over_even_without_new_eagle_seeds() {
        use pinterest_digger::gallery::Direction::*;
        assert!(!crate::exhausted(Roam, 5));
        assert!(crate::exhausted(Roam, 6));
        assert!(!crate::exhausted(Balanced, 11));
        assert!(crate::exhausted(Balanced, 12));
        assert!(!crate::exhausted(Deep, 1000));
    }
    #[test]
    fn local_encoder_handles_raster_and_invalid_input() {
        let path = Path::new("assets/pinterestDigger.svg");
        assert!(infer(path).unwrap().is_none());
        let pic = std::env::temp_dir().join(format!("pd-pic-{}.png", rand::random::<u64>()));
        crate::demo_image(1).save(&pic).unwrap();
        let result = infer(&pic).unwrap();
        std::fs::remove_file(pic).unwrap();
        let vector = result.expect("local CLIP embedding");
        assert_eq!(vector.len(), 512);
        assert!((vector.iter().map(|x| x * x).sum::<f32>() - 1.).abs() < 0.001);
    }
}
