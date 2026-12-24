use pinterest_digger::gallery::{Slide, Source};
use rand::Rng;
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    path::PathBuf,
};

// Only the pin ID and the existing cache content key identify a picture. Never
// persist a page URL, Eagle metadata, local file path or browser state.
pub(crate) fn id(slide: &Slide) -> Option<&str> {
    let id = slide
        .pin
        .as_deref()?
        .trim_end_matches('/')
        .rsplit('/')
        .next()?;
    valid(id).then_some(id)
}
pub(crate) fn valid(id: &str) -> bool {
    (1..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}
pub(crate) fn content(slide: &Slide) -> Option<u64> {
    let Source::Local(path) = &slide.source else {
        return None;
    };
    let (_, key) = path.file_stem()?.to_str()?.split_once('-')?;
    (key.len() == 16)
        .then(|| u64::from_str_radix(key, 16).ok())
        .flatten()
}
pub fn same(a: &Slide, b: &Slide) -> bool {
    a.pin == b.pin || content(a).is_some_and(|key| Some(key) == content(b))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Regular,
    Cooldown,
    Reserve,
}

#[derive(Default)]
pub struct History {
    path: Option<PathBuf>,
    pins: HashMap<String, u64>,
    images: HashMap<u64, u64>,
    position: u64,
    // Entries with a position greater than this have appeared this round.
    boundary: u64,
}

impl History {
    pub fn open(root: Option<PathBuf>) -> io::Result<Self> {
        let Some(root) = root else {
            return Ok(Self::default());
        };
        fs::create_dir_all(&root)?;
        let path = root.join("view-history.jsonl");
        let mut history = Self {
            path: Some(path.clone()),
            ..Self::default()
        };
        let file = match fs::File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(history),
            Err(e) => return Err(e),
        };
        for line in BufReader::new(file).split(b'\n') {
            let line = line?;
            if let Ok((pin, image, rollover)) =
                serde_json::from_slice::<(&str, Option<u64>, bool)>(&line)
                && valid(pin)
            {
                history.apply(pin, image, rollover);
            }
        }
        Ok(history)
    }
    fn apply(&mut self, pin: &str, image: Option<u64>, rollover: bool) {
        if rollover {
            self.boundary = self.position;
        }
        self.position += 1;
        self.pins.insert(pin.to_owned(), self.position);
        if let Some(image) = image {
            self.images.insert(image, self.position);
        }
    }
    pub fn last(&self, slide: &Slide) -> u64 {
        let pin = id(slide).and_then(|key| self.pins.get(key));
        let image = content(slide).and_then(|key| self.images.get(&key));
        pin.max(image).copied().unwrap_or(0)
    }
    pub fn viewed(&self, slide: &Slide) -> bool {
        self.last(slide) > self.boundary
    }

    // A single append per displayed frame. Neither decoding a candidate nor
    // navigating backwards should consume a new shuffle round.
    pub fn record(&mut self, slide: &Slide, rollover: bool) -> io::Result<()> {
        let Some(pin) = id(slide) else { return Ok(()) };
        let image = content(slide);
        self.apply(pin, image, rollover);
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        let mut row = serde_json::to_vec(&(pin, image, rollover))?;
        row.push(b'\n');
        file.write_all(&row)
    }

    // Prefer never displayed, then remaining entries of this round. On a
    // wrap keep the most recent frames out of the draw when possible. When
    // the pool is tiny, use the oldest instead of immediately bouncing back.
    #[cfg(test)]
    pub fn choose<'a>(&self, choices: impl Iterator<Item = &'a Slide>) -> Option<Slide> {
        self.weighted(choices, |_| (Priority::Regular, false, 1.0))
    }
    pub fn weighted<'a>(
        &self,
        choices: impl Iterator<Item = &'a Slide>,
        rank: impl Fn(&Slide) -> (Priority, bool, f64),
    ) -> Option<Slide> {
        choices
            .min_by_key(|slide| {
                let (priority, limited, cost) = rank(slide);
                let last = self.last(slide);
                let recent = last != 0 && self.position - last < 24;
                (
                    priority,
                    // Don't force the rejected tail of a round before allowing
                    // clean repeats. Mild hints still affect only the draw.
                    cost >= 3.0,
                    last > self.boundary,
                    last != 0,
                    if recent { last } else { 0 },
                    limited && last == 0,
                    draw(if limited { cost * 12. } else { cost }),
                )
            })
            .cloned()
    }
}
// Exponential race: the smallest draw wins with probability proportional
// to 1/cost. Positive finite IEEE-754 values sort in bit order.
pub fn draw(cost: f64) -> u64 {
    (-(1.0 - rand::rng().random::<f64>()).ln() * cost)
        .abs()
        .to_bits()
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn pin(n: usize) -> Slide {
        Slide {
            pin: Some(format!("https://www.pinterest.com/pin/{n}/")),
            name: String::new(),
            related_to: None,
            source: Source::Local(format!("{n:016x}-{n:016x}.png").into()),
        }
    }
    #[test]
    fn full_cache_without_replacement_for_two_rounds() {
        let pool: Vec<_> = (1..=3300).map(pin).collect();
        let mut h = History::default();
        let mut prior = None;
        for round in 0..2 {
            let mut displayed = HashSet::new();
            for i in 0..pool.len() {
                let frame = h
                    .choose(
                        pool.iter()
                            .filter(|s| prior.as_ref().is_none_or(|p| !same(s, p))),
                    )
                    .unwrap();
                assert!(displayed.insert(frame.pin.clone()), "duplicate at {i}");
                let rollover = h.viewed(&frame);
                assert_eq!(rollover, round > 0 && i == 0);
                h.record(&frame, rollover).unwrap();
                prior = Some(frame);
            }
            assert_eq!(displayed.len(), pool.len());
        }
    }
    #[test]
    fn clean_round_can_restart_before_soft_rejects_are_exhausted() {
        let [clean, weak] = [pin(1), pin(2)];
        let mut h = History::default();
        h.record(&weak, false).unwrap();
        h.record(&clean, true).unwrap();
        let choose = |s: &Slide| (Priority::Regular, false, if s == &weak { 5. } else { 1. });
        assert_eq!(
            h.weighted([&clean, &weak].into_iter(), choose),
            Some(clean.clone())
        );
        assert_eq!(h.weighted([&weak].into_iter(), choose), Some(weak.clone()));
    }
    #[test]
    fn newly_added_picture_beats_replays_even_after_rollover() {
        let [a, b, c] = [pin(1), pin(2), pin(3)];
        let mut h = History::default();
        h.record(&a, false).unwrap();
        h.record(&b, false).unwrap();
        h.record(&a, true).unwrap();
        assert_eq!(h.choose([&a, &b, &c].into_iter()).unwrap(), c);
        assert!(!h.viewed(&c));
        let mut alias = pin(4);
        alias.source = b.source.clone();
        h.record(&alias, false).unwrap();
        assert!(h.viewed(&b));
        let mut eagle = pin(4);
        eagle.source = Source::Eagle("item".into());
        assert!(h.viewed(&eagle));
    }
}
