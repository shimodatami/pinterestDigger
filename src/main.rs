#![cfg_attr(windows, windows_subsystem = "windows")]

mod avoid;
mod controls;
mod history;
mod retention;
mod update;
mod visual;
use controls::{Icon, Tone, icon_button, rail};
use gpui::{prelude::FluentBuilder, *};
use history::History;
use image::{DynamicImage, ImageReader, Limits, Rgba, RgbaImage};
use pinterest_digger::{
    access::AccessStop,
    browser::{self, Action, BrowserHandle, Job, Site},
    eagle::Eagle,
    gallery::{Direction, Settings, Slide, Source, load_deck, local_slide, route, shuffle_seeds},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use visual::Tier;

const TITLE: &str = "pinterestDigger";
const BLACK: u32 = 0x090909;
const PANEL: u32 = 0x1a1a1a;
const BORDER: u32 = 0x393939;
const TEXT: u32 = 0xf0eee9;
const MUTED: u32 = 0xb5b1aa;
const FADE: Duration = Duration::from_millis(420);

#[cfg(windows)]
fn native_handle(window: &Window) -> usize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get() as usize,
        _ => 0,
    }
}

#[cfg(windows)]
fn pointer_inside(hwnd: usize, fallback: bool) -> bool {
    use windows_sys::Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::Gdi::ScreenToClient,
        UI::WindowsAndMessaging::{GetClientRect, GetCursorPos, IsChild, WindowFromPoint},
    };
    if hwnd == 0 {
        return false;
    }
    let hwnd = hwnd as HWND;
    unsafe {
        let mut p = POINT::default();
        let mut r = RECT::default();
        if GetCursorPos(&mut p) == 0 {
            return fallback;
        }
        if GetClientRect(hwnd, &mut r) == 0 {
            return false;
        }
        let hit = WindowFromPoint(p);
        if hit != hwnd && IsChild(hwnd, hit) == 0 {
            return false;
        }
        ScreenToClient(hwnd, &mut p) != 0
            && p.x >= r.left
            && p.y >= r.top
            && p.x < r.right
            && p.y < r.bottom
    }
}

#[cfg(not(windows))]
fn native_handle(_: &Window) -> usize {
    0
}
#[cfg(not(windows))]
fn pointer_inside(_: usize, _: bool) -> bool {
    true
}

#[derive(Clone, Copy)]
struct DragOrigin {
    mouse: (i32, i32),
    window: (i32, i32),
}

#[cfg(windows)]
fn drag_origin(hwnd: usize, position: Point<Pixels>, scale: f32) -> Option<DragOrigin> {
    use windows_sys::Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::Gdi::ClientToScreen,
        UI::WindowsAndMessaging::GetWindowRect,
    };
    let mut mouse = POINT {
        x: (f32::from(position.x) * scale).round() as i32,
        y: (f32::from(position.y) * scale).round() as i32,
    };
    let mut bounds = RECT::default();
    if hwnd == 0
        || unsafe {
            ClientToScreen(hwnd as HWND, &mut mouse) == 0
                || GetWindowRect(hwnd as HWND, &mut bounds) == 0
        }
    {
        return None;
    }
    Some(DragOrigin {
        mouse: (mouse.x, mouse.y),
        window: (bounds.left, bounds.top),
    })
}
#[cfg(not(windows))]
fn drag_origin(_: usize, _: Point<Pixels>, _: f32) -> Option<DragOrigin> {
    None
}

#[cfg(windows)]
fn move_native_window(hwnd: usize, start: DragOrigin, position: Point<Pixels>, scale: f32) {
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos},
    };
    let Some(capture) = drag_origin(hwnd, position, scale) else {
        return;
    };
    let hwnd = hwnd as HWND;
    // GPUI already owns capture between client MouseDown and MouseUp. Screen positions
    // stay stable while the window is moving, unlike coordinates relative to its client.
    unsafe {
        let (dx, dy) = (
            capture.mouse.0 - start.mouse.0,
            capture.mouse.1 - start.mouse.1,
        );
        let moved = capture.window != start.window;
        let target = (start.window.0 + dx, start.window.1 + dy);
        if (moved || dx.abs() >= 5 || dy.abs() >= 5) && target != capture.window {
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                target.0,
                target.1,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}
#[cfg(not(windows))]
fn move_native_window(_: usize, _: DragOrigin, _: Point<Pixels>, _: f32) {}

#[cfg(windows)]
fn restore_window(hwnd: usize) {
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{SW_RESTORE, ShowWindowAsync},
    };
    if hwnd != 0 {
        unsafe {
            ShowWindowAsync(hwnd as HWND, SW_RESTORE);
        }
    }
}
#[cfg(not(windows))]
fn restore_window(_: usize) {}

#[derive(Clone)]
struct Displayed {
    slide: Slide,
    image: Arc<RenderImage>,
    original: (u32, u32),
    eagle_path: Option<PathBuf>,
}

#[derive(Clone)]
struct Launch {
    settings: Option<PathBuf>,
    queue: Option<PathBuf>,
    demo: bool,
    port: u16,
    web_crawl: Option<String>,
    site: Option<Site>,
}
impl Launch {
    fn parse(args: impl IntoIterator<Item = OsString>) -> Self {
        let mut launch = Self {
            settings: browser::data_dir().map(|p| p.join("settings.json")),
            queue: None,
            demo: false,
            port: 41595,
            web_crawl: None,
            site: Some(Site::Pinterest),
        };
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--offline") => launch.site = None,
                Some("--demo") => launch.demo = true,
                Some("--queue") => launch.queue = args.next().map(PathBuf::from),
                Some("--test-settings") => launch.settings = args.next().map(PathBuf::from),
                Some("--web-crawl") => {
                    launch.web_crawl = args.next().and_then(|a| a.to_str().map(String::from))
                }
                Some("--test-eagle-port") => {
                    if let Some(p) = args
                        .next()
                        .and_then(|a| a.to_str()?.parse().ok())
                        .filter(|p| *p != 0)
                    {
                        launch.site = None;
                        launch.port = p;
                    }
                }
                _ => {}
            }
        }
        if let Some(raw) = std::env::var_os("PINTERESTDIGGER_WEB_FIXTURE") {
            // A fixture must opt in on both channels. Never fall back to a live site.
            let port = raw.to_str().and_then(|s| s.parse::<u16>().ok());
            assert!(
                launch.site.is_none() && port == Some(launch.port) && launch.port != 41595,
                "fixture needs an isolated Eagle port"
            );
            launch.site = Some(Site::Fixture(launch.port));
        }
        launch
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    Reading,
    LeavingBranch,
    SignIn,
}

// A scheduled switch becomes playable only when it has a first pin.
enum Frontier {
    Pin(String),
    Switch(Slide),
    Recommendations,
}
impl Frontier {
    fn url(&self) -> Option<&str> {
        match self {
            Self::Pin(pin) => Some(pin),
            Self::Switch(seed) => seed.pin.as_deref(),
            Self::Recommendations => Some(browser::HOME),
        }
    }
}

const FEED_INTERVAL: Duration = Duration::from_secs(45);

fn remember(recent: &mut Vec<String>, pin: &str, limit: usize) {
    recent.retain(|p| p != pin);
    recent.push(pin.to_owned());
    if recent.len() > limit {
        recent.remove(0);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AvoidView {
    Topics,
    Tags,
    History,
}
fn accepts(cost: f64, draw: f64) -> bool {
    draw * cost < 1.
}
fn exhausted(direction: Direction, count: usize) -> bool {
    match direction {
        Direction::Deep => false,
        Direction::Balanced => count >= 12,
        Direction::Roam => count >= 6,
    }
}
struct Viewer {
    hwnd: usize,
    launch: Launch,
    eagle: Eagle,
    focus: FocusHandle,
    prefs: Settings,
    seeds: Vec<Slide>,
    library: Vec<Slide>,
    last_seed: Option<String>,
    groups: HashMap<String, Vec<String>>,
    recent_roots: Vec<String>,
    routes: VecDeque<String>,
    roam_steps: usize,
    history: History,
    avoid: avoid::Avoid,
    avoid_page: Option<usize>,
    avoid_view: AvoidView,
    visual: visual::Visual,
    screening: Option<(browser::Reply, Instant)>,
    supply: HashMap<String, usize>,
    pause_until: Option<Instant>,
    deferred: Option<u64>,
    recent_supply: VecDeque<String>,
    recent_subjects: VecDeque<Option<&'static str>>,
    undo_until: Option<Instant>,
    indexing: bool,
    next_requested: bool,
    pool: Vec<Slide>,
    deck: Vec<Slide>,
    generation: u64,
    current: Option<Displayed>,
    old: Option<(Arc<RenderImage>, Instant)>,
    cursor: Option<usize>,
    cache: Option<(usize, Displayed)>,
    loading: bool,
    reserve: HashMap<PathBuf, Slide>,
    displaced: HashSet<PathBuf>,
    desired: Option<usize>,
    bad: HashSet<usize>,
    saved: HashSet<PathBuf>,
    registered: HashSet<String>,
    saving: bool,
    updates: update::Updater,
    clip_ok: Option<bool>,
    due: Instant,
    browsing: bool,
    selecting: bool,
    paused: bool,
    panel: bool,
    limits: Option<Settings>,
    pruning: bool,
    prune_due: bool,
    inside: bool,
    drag_origin: Option<DragOrigin>,
    over_controls: bool,
    error: Option<String>,
    toast: Option<(String, Instant)>,
    browser: Option<BrowserHandle>,
    web_active: bool,
    web_job: u64,
    web_generation: u64,
    pending: Option<Pending>,
    stopped: Option<AccessStop>,
    seen: HashSet<String>,
    cached_images: HashSet<PathBuf>,
    frontier: Option<Frontier>,
    feed_after: Option<Instant>,
    retry_after: Option<Instant>,
    retry_delay: Duration,
    branch_len: usize,
    candidates: usize,
}

impl Viewer {
    fn new(launch: Launch, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(w, cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(45))
                    .await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let eagle = Eagle::new(launch.port);
        let prefs = Settings::load(launch.settings.as_deref());
        let root = launch.site.and_then(|_| browser::data_dir());
        let indexing = root.is_some();
        let history = History::open(root.clone());
        let avoid = avoid::Avoid::open(root.clone());
        if let Some(dir) = root {
            // Scan once off the UI thread. Merge rather than replace if a download won the race.
            let task = cx.background_executor().spawn(async move {
                retention::prune(&dir, prefs, &HashSet::new());
                let paths = std::fs::read_dir(dir.join("cache-hd"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| {
                        pinterest_digger::gallery::raster_path(&e.path())
                            && e.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
                    })
                    .map(|e| e.path())
                    .collect::<HashSet<_>>();
                let reserve = paths
                    .iter()
                    .filter_map(|path| {
                        browser::cached_slide(path).map(|slide| (path.clone(), slide))
                    })
                    .collect::<HashMap<_, _>>();
                (paths, reserve)
            });
            cx.spawn(async move |this, cx| {
                let (paths, reserve) = task.await;
                let _ = this.update(cx, |s, cx| {
                    s.indexing = false;
                    s.reserve.extend(reserve);
                    s.index_visual();
                    s.cached_images.extend(paths);
                    if s.web_active
                        && !s.loading
                        && let Some(i) = s.desired
                    {
                        s.jump(i, cx);
                    }
                    s.start_cached(cx);
                    s.fulfill_next(cx);
                    cx.notify();
                });
            })
            .detach();
        }
        let mut s = Self {
            updates: update::Updater::new(
                matches!(launch.site, Some(Site::Pinterest))
                    && !launch.demo
                    && launch.web_crawl.is_none()
                    && launch.queue.is_none(),
            ),
            clip_ok: None,
            hwnd: native_handle(w),
            launch,
            eagle,
            focus,
            prefs,
            seeds: Vec::new(),
            library: Vec::new(),
            last_seed: None,
            groups: HashMap::new(),
            recent_roots: Vec::new(),
            routes: VecDeque::new(),
            roam_steps: 0,
            history: History::default(),
            avoid: avoid::Avoid::default(),
            avoid_page: None,
            avoid_view: AvoidView::Topics,
            visual: visual::Visual::default(),
            screening: None,
            supply: HashMap::new(),
            pause_until: None,
            deferred: None,
            recent_supply: VecDeque::new(),
            recent_subjects: VecDeque::new(),
            undo_until: None,
            indexing,
            next_requested: false,
            pool: Vec::new(),
            deck: Vec::new(),
            generation: 0,
            current: None,
            old: None,
            cursor: None,
            cache: None,
            loading: false,
            reserve: HashMap::new(),
            displaced: HashSet::new(),
            desired: None,
            bad: HashSet::new(),
            saved: HashSet::new(),
            registered: HashSet::new(),
            saving: false,
            due: Instant::now(),
            browsing: false,
            selecting: false,
            paused: false,
            panel: false,
            limits: None,
            pruning: false,
            prune_due: false,
            inside: false,
            drag_origin: None,
            over_controls: false,
            error: None,
            toast: None,
            browser: None,
            web_job: 0,
            web_generation: 0,
            pending: None,
            stopped: None,
            frontier: None,
            feed_after: None,
            retry_after: None,
            retry_delay: FEED_INTERVAL,
            branch_len: 0,
            candidates: 0,
            seen: HashSet::new(),
            cached_images: HashSet::new(),
            web_active: false,
        };
        match avoid {
            Ok(a) => s.avoid = a,
            Err(_) => s.toast("Could not load Avoid history. Original file kept."),
        }
        s.visual.rebuild(&s.avoid);
        match history {
            Ok(h) => s.history = h,
            Err(_) => s.toast("Viewing history unavailable. This session only."),
        }
        if let Some(url) = s.launch.web_crawl.clone() {
            if let Some(pin) =
                pinterest_digger::gallery::pin_url(&url).filter(|_| s.launch.site.is_some())
            {
                s.web_active = true;
                s.frontier = Some(Frontier::Pin(pin.clone()));
                s.seen.insert(pin);
                s.request(false, cx);
            } else {
                s.fail("Enter a valid pin URL.", cx);
            }
        } else if let Some(path) = s.launch.queue.clone() {
            s.open_paths(vec![path], cx);
        } else if s.launch.demo {
            s.demo(cx);
        } else {
            s.connect(cx);
        }
        s
    }

    fn hold(&mut self) {
        self.due = Instant::now() + Duration::from_secs(self.prefs.seconds);
    }
    fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now() + Duration::from_secs(3)));
    }
    fn frozen(&self) -> bool {
        self.paused || self.panel || self.over_controls || self.selecting || self.browsing
    }
    fn update_hover(&mut self, inside: bool, cx: &mut Context<Self>) {
        if self.inside != inside {
            self.inside = inside;
            if !inside && self.over_controls {
                self.over_controls = false;
                self.hold();
            }
            cx.notify();
        }
    }
    fn prune_cache(&mut self, cx: &mut Context<Self>) {
        self.prune_due = false;
        let prefs = self.prefs;
        if prefs.cache_days == 0 && prefs.cache_mib == 0 {
            return;
        }
        let Some(root) = browser::data_dir() else {
            return;
        };
        let start = self.cursor.unwrap_or(0).saturating_sub(4);
        let protected = self
            .deck
            .iter()
            .skip(start)
            .chain(self.current.iter().map(|d| &d.slide))
            .filter_map(|s| match &s.source {
                Source::Local(p) => Some(p.clone()),
                _ => None,
            })
            .collect();
        self.pruning = true;
        let task = cx
            .background_executor()
            .spawn(async move { retention::prune(&root, prefs, &protected) });
        cx.spawn(async move |this,cx| {
            let removed=task.await;
            let _=this.update(cx,|s,cx| {
                s.pruning=false;
                if removed.is_empty(){return;}
                let evicted=|slide:&Slide| matches!(&slide.source,Source::Local(path) if removed.contains(path));
                s.cached_images.retain(|p| !removed.contains(p));
                s.reserve.retain(|p,_| !removed.contains(p));
                s.bad.extend(s.deck.iter().enumerate().filter_map(|(i,slide)|evicted(slide).then_some(i)));
                if s.next_requested {s.fulfill_next(cx);}
                cx.notify();
            });
        }).detach();
    }
    fn tick(&mut self, cx: &mut Context<Self>) {
        self.updates.poll(cx);
        if self.updates.restarting {
            return;
        }
        let now = Instant::now();
        self.update_hover(pointer_inside(self.hwnd, self.inside), cx);
        if self
            .old
            .as_ref()
            .is_some_and(|(_, start)| now.duration_since(*start) >= FADE)
        {
            self.old = None;
            cx.notify();
        }
        if self.undo_until.is_some_and(|until| now >= until) {
            self.undo_until = None;
            cx.notify();
        }
        if self.toast.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.toast = None;
            cx.notify();
        }
        let at_seed = self
            .current
            .as_ref()
            .is_some_and(|frame| matches!(frame.slide.source, Source::Eagle(_)));
        if !self.next_requested
            && !self.frozen()
            && (!at_seed || self.web_active)
            && self.pending != Some(Pending::SignIn)
            && self.stopped != Some(AccessStop::NeedsUser)
            && self.current.is_some()
            && self.desired.is_none()
            && now >= self.due
        {
            if !self.web_active || self.next_index(1).is_some() {
                self.hold();
                self.step(1, cx);
            } else if !self.loading {
                self.bridge(cx);
            }
        }
        let was_waiting = self.pending.is_some();
        let analyzed = self.visual.collect(&self.avoid);
        if analyzed {
            if !self.visual.feedback_pending(&self.avoid) {
                self.learn();
            }
            if !self.loading
                && let Some(i) = self.desired
            {
                self.jump(i, cx);
            }
            self.start_cached(cx);
            if self.avoid_page.is_some() {
                cx.notify();
            }
        }
        self.poll_web(cx);
        if self.prune_due && !self.pruning && !self.saving && !self.loading {
            self.prune_cache(cx);
        }
        if self.next_requested
            && (analyzed || self.next_index(1).is_some() || (was_waiting && self.pending.is_none()))
        {
            self.fulfill_next(cx);
        }
        self.fill_web(cx);
    }
    // Keep two pins ahead, plus a single trial across a planned branch boundary.
    fn fill_web(&mut self, cx: &mut Context<Self>) {
        if !self.web_active
            || self.panel
            || self.browsing
            || self.selecting
            || (self.paused && !self.next_requested)
            || self.pending.is_some()
            || self.stopped.is_some()
            || self.retry_after.is_some_and(|at| at > Instant::now())
            || self.pause_until.is_some_and(|at| at > Instant::now())
            || self.desired.is_some()
        {
            return;
        }
        let ahead = self.cursor.map_or(0, |i| {
            self.deck[i + 1..]
                .iter()
                .filter(|s| self.normal(s))
                .take(3)
                .count()
        });
        if ahead > 2
            || (ahead == 2
                && !matches!(
                    self.frontier,
                    Some(Frontier::Switch(_) | Frontier::Recommendations)
                ))
        {
            return;
        }
        if matches!(self.frontier, Some(Frontier::Recommendations))
            && self.feed_after.is_some_and(|at| at > Instant::now())
        {
            return;
        }
        if self.frontier.is_none() {
            if self.cursor.is_none() {
                return;
            }
            let Some(pin) = self.deck.last().and_then(|s| s.pin.clone()) else {
                return;
            };
            self.seen.insert(pin.clone());
            self.frontier = Some(Frontier::Pin(pin));
        }
        self.request(false, cx);
    }
    fn invalidate(&mut self) {
        self.next_requested = false;
        self.generation = self.generation.wrapping_add(1);
        self.cache = None;
        self.loading = false;
        self.desired = None;
        self.bad.clear();
    }
    fn set_deck(&mut self, seeds: Vec<Slide>, pool: Vec<Slide>, cx: &mut Context<Self>) {
        self.invalidate();
        self.seeds = seeds;
        self.pool = pool;
        self.deck = route(&self.seeds, &self.pool, self.prefs.direction);
        self.cursor = None;
        self.browsing = false;
        self.error = None;
        self.panel = false;
        self.find_start(cx);
        cx.notify();
    }
    fn find_start(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self.next_index(1) {
            self.jump(index, cx);
        } else {
            self.fail("No images available.", cx);
        }
    }
    fn fail(&mut self, error: impl Into<String>, cx: &mut Context<Self>) {
        self.browsing = false;
        self.desired = None;
        let error = error.into();
        if self.current.is_some() {
            self.toast(error);
        } else {
            self.error = Some(error);
        }
        cx.notify();
    }
    fn connect(&mut self, cx: &mut Context<Self>) {
        if self.pending == Some(Pending::SignIn) {
            self.toast("Close the sign-in window first.");
            cx.notify();
            return;
        }
        self.reset_web();
        self.invalidate();
        self.browsing = true;
        self.panel = false;
        self.error = None;
        let request = self.generation;
        let eagle = self.eagle.clone();
        let skip_small = self.prefs.skip_small;
        let task = cx.background_executor().spawn(async move {
            eagle.library_pins(skip_small).map(|mut library| {
                shuffle_seeds(&mut library.seeds);
                library
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                if s.generation != request {
                    return;
                }
                let seeds = result.map(|library| {
                    s.registered = library.registered;
                    s.groups = library.groups;
                    s.avoid.reweight(&s.groups);
                    s.saved.clear();
                    library.seeds
                });
                match seeds {
                    Ok(seeds) if s.launch.site.is_some() && !s.restricted() => {
                        s.web_active = true;
                        s.library = seeds.clone();
                        s.seeds = seeds;
                        if let Some(start) = s.take_seed() {
                            let seeds = std::mem::take(&mut s.seeds);
                            s.set_deck(vec![start], Vec::new(), cx);
                            s.seeds = seeds;
                        } else {
                            s.deck.clear();
                            s.seeds.clear();
                            s.cursor = None;
                            s.browsing = false;
                            s.frontier = Some(Frontier::Recommendations);
                            s.fill_web(cx);
                        }
                    }
                    Ok(seeds) if seeds.is_empty() => s.fail(
                        if skip_small {
                            "No large images found. Allow smaller images in F2."
                        } else {
                            "No images with Pinterest links found."
                        },
                        cx,
                    ),
                    Ok(mut seeds) => {
                        seeds.retain(|sld| !s.avoid.excludes(sld));
                        s.set_deck(seeds, Vec::new(), cx)
                    }
                    Err(message) => s.fail(message, cx),
                }
            });
        })
        .detach();
        cx.notify();
    }
    fn demo(&mut self, cx: &mut Context<Self>) {
        self.reset_web();
        let seeds = [1, 2].into_iter().map(|id| demo_slide(id, None)).collect();
        let related = (3..13)
            .map(|id| demo_slide(id, Some(if id < 8 { 1 } else { 2 })))
            .collect();
        self.set_deck(seeds, related, cx);
    }
    fn reset_web(&mut self) {
        // Reindexing a queue invalidates its image decodes, not a prefetched
        // browser trail. Keep that trail until a new branch or session starts.
        self.web_generation = self.web_generation.wrapping_add(1);
        self.web_active = false;
        self.screening = None;
        self.pause_until = None;
        self.deferred = None;
        self.supply.clear();
        self.recent_supply.clear();
        self.recent_subjects.clear();
        self.library.clear();
        self.displaced.clear();
        self.routes.clear();
        self.roam_steps = 0;
        self.next_requested = false;
        self.pending = None;
        if !self.restricted() {
            self.stopped = None;
        }
        self.frontier = None;
        self.feed_after = None;
        self.retry_after = None;
        self.retry_delay = FEED_INTERVAL;
        self.branch_len = 0;
        self.candidates = 0;
        self.seen.clear();
        self.paused = false;
    }
    fn hover_status(&self) -> String {
        match (self.pending, self.stopped) {
            (Some(Pending::SignIn), _) | (_, Some(AccessStop::NeedsUser)) => {
                "Sign in · R to resume"
            }
            (_, Some(AccessStop::Forbidden)) => "Access denied",
            (_, Some(AccessStop::RateLimited { .. })) => "Rate limited",
            (_, Some(AccessStop::Http(code))) => return format!("HTTP {code} · R to retry"),
            (_, Some(AccessStop::WebError(code))) => {
                return format!("WebView2 error {code} · R to retry");
            }
            (_, Some(AccessStop::RuntimeUnavailable)) => "WebView2 unavailable",
            (_, Some(AccessStop::UnknownOrigin)) => "Untrusted destination",
            (_, Some(_)) => "Stopped · F2 for details",
            _ if self.retry_after.is_some() => "Waiting to retry",
            _ if self.next_requested => "Next requested",
            (Some(Pending::LeavingBranch), _) => "Switching branches",
            (Some(Pending::Reading), _) => match self.frontier {
                Some(Frontier::Switch(_)) => "Preparing next branch",
                Some(Frontier::Recommendations) => "Browsing recommendations",
                _ if self.candidates > 0 => {
                    return format!("Prefetching · queued: {}", self.candidates);
                }
                _ => "Loading related pins",
            },
            _ if self.paused => "Paused",
            _ if matches!(self.frontier, Some(Frontier::Recommendations)) => {
                "Waiting for recommendations"
            }
            _ if self.loading => "Preparing next image",
            _ if self.over_controls => "Autoplay on hold",
            _ if self.candidates > 0 => return format!("Playing · queued: {}", self.candidates),
            _ => "Playing",
        }
        .to_owned()
    }
    fn status(&self) -> String {
        match (self.pending, self.stopped) {
            (Some(Pending::Reading), _) if matches!(self.frontier, Some(Frontier::Switch(_))) => {
                "Preparing next Eagle image…"
            }
            (Some(Pending::Reading), _)
                if matches!(self.frontier, Some(Frontier::Recommendations)) =>
            {
                "Browsing recommendations…"
            }
            (Some(Pending::Reading), _) if self.candidates > 0 => {
                return format!("Prefetching · queued: {}", self.candidates);
            }
            (Some(Pending::Reading), _) => "Checking image size…",
            (Some(Pending::LeavingBranch), _) => "Switching Eagle images…",
            (Some(Pending::SignIn), _) => "Close sign-in, then press R",
            (_, Some(AccessStop::NeedsUser)) => "Sign in, then press R",
            (_, Some(AccessStop::Forbidden)) => "Access denied · Stopped",
            (_, Some(AccessStop::RateLimited { .. })) => "Rate limited · Stopped",
            (_, Some(stop)) => return stop.label(),
            _ if self.browsing => "Loading Eagle…",
            _ if self.web_active && self.paused => "Paused",
            _ if self.retry_after.is_some() => "Waiting to retry…",
            _ if matches!(self.frontier, Some(Frontier::Recommendations)) => {
                "Waiting for recommendations"
            }
            _ if self.web_active && self.over_controls => "Autoplay on hold",
            _ if self.web_active && self.loading => "Preparing next image…",
            _ if self.web_active && self.candidates > 0 => {
                return format!("Playing · queued: {}", self.candidates);
            }
            _ if self.web_active => "Playing",
            _ => "Not connected",
        }
        .to_owned()
    }
    fn stop_web(&mut self, stop: AccessStop, cx: &mut Context<Self>) {
        self.pending = None;
        self.next_requested = false;
        self.stopped = Some(stop);
        let msg = if stop == AccessStop::NeedsUser {
            "L to sign in · R to resume".to_string()
        } else {
            stop.label()
        };
        self.fail(msg, cx);
    }
    fn restricted(&self) -> bool {
        matches!(
            self.stopped,
            Some(AccessStop::RateLimited { .. } | AccessStop::Forbidden)
        )
    }
    fn request(&mut self, login: bool, cx: &mut Context<Self>) {
        if self.restricted() {
            self.toast("Check rate limits or access permissions.");
            cx.notify();
            return;
        }
        if self.pending.is_some() || (!login && !self.web_active) || self.browsing {
            return;
        }
        // A late reply from the previous branch can arrive before the newly
        // selected Eagle start is screened. Don't start its page in that gap.
        if !login && self.desired.is_some() && !self.loading {
            return;
        }
        if !login && let Some(Frontier::Switch(seed)) = &self.frontier {
            if self.visual.feedback_pending(&self.avoid)
                || self.visual.screen_seed(seed, &self.eagle)
            {
                return;
            }
            if !self.normal(seed) || self.cooling(seed) {
                self.retire_route();
                return;
            }
        }
        let Some(site) = self.launch.site else { return };
        let action = if login {
            self.next_requested = false;
            Action::Login
        } else if let Some(pin) = self.frontier.as_ref().and_then(Frontier::url) {
            Action::Read {
                seed: pin.to_owned(),
                skip_small: self.prefs.skip_small,
                seen: self.seen.union(self.avoid.pins()).cloned().collect(),
            }
        } else {
            return;
        };
        if self.browser.is_none() {
            self.browser = browser::spawn_browser(site);
        }
        self.web_job = self.web_job.wrapping_add(1);
        let job = Job {
            id: self.web_job,
            generation: self.web_generation,
            action,
        };
        if !self
            .browser
            .as_ref()
            .is_some_and(|h| h.send.send(job).is_ok())
        {
            self.browser = None;
            self.stop_web(AccessStop::RuntimeUnavailable, cx);
            return;
        }
        if !login && matches!(self.frontier, Some(Frontier::Recommendations)) {
            self.feed_after = Some(Instant::now() + FEED_INTERVAL);
        }
        self.retry_after = None;
        self.pending = Some(if login {
            Pending::SignIn
        } else {
            Pending::Reading
        });
        self.stopped = None;
        self.panel = false;
        self.error = None;
        if self.undo_until.is_none() {
            self.toast = None;
        }
        cx.notify();
    }
    fn retry(&mut self, cx: &mut Context<Self>) {
        if !self.restricted()
            && self.web_active
            && self.pending.is_none()
            && (self.stopped.is_some()
                || self.retry_after.is_some()
                || matches!(self.frontier, Some(Frontier::Recommendations)))
        {
            self.hold();
            self.request(false, cx);
        }
    }
    // A tag match can break a tie, never outrank an unseen seed. The order
    // is randomized at connect time; cache plays can change the ranks later.
    fn preferred_seed(&self, pool: &[Slide]) -> Option<usize> {
        let recent: HashSet<_> = self
            .recent_roots
            .iter()
            .rev()
            .take(2)
            .filter_map(|p| self.groups.get(p))
            .flatten()
            .filter(|g| !g.starts_with("tag:") || avoid::detail_tag(g).is_some())
            .collect();
        let weighted = !self.avoid.entries().is_empty();
        pool.iter()
            .enumerate()
            .rev()
            .filter(|(_, s)| self.normal(s))
            .min_by_key(|(_, slide)| {
                let last = self.history.last(slide);
                let overlap = slide
                    .pin
                    .as_ref()
                    .and_then(|p| self.groups.get(p))
                    .map_or(0, |v| v.iter().filter(|g| recent.contains(*g)).count());
                // Novelty remains the first gate. A soft cost changes the lottery,
                // not eligibility. Keep original diversity ordering without feedback.
                if weighted {
                    (
                        last != 0,
                        history::draw(self.weight(slide) * (1.0 + overlap as f64)),
                        last,
                    )
                } else {
                    (last != 0, last, overlap as u64)
                }
            })
            .map(|(i, _)| i)
    }
    fn take_seed(&mut self) -> Option<Slide> {
        self.seeds
            .retain(|s| s.pin.as_ref().is_some_and(|p| !self.seen.contains(p)));
        let index = self.preferred_seed(&self.seeds)?;
        let slide = self.seeds.swap_remove(index);
        let pin = slide.pin.as_ref()?;
        self.seen.insert(pin.clone());
        remember(&mut self.recent_roots, pin, 3);
        Some(slide)
    }
    fn append_seed(&mut self) -> bool {
        let Some(row) = self.take_seed() else {
            return false;
        };
        self.deck.push(row);
        self.frontier = None;
        self.branch_len = 0;
        self.candidates = 0;
        true
    }
    fn plan_route(&mut self, pin: String) {
        self.frontier = Some(Frontier::Pin(pin.clone()));
        if self.prefs.direction == Direction::Roam {
            // Rotate three live routes. Periodically retire the oldest route
            // for a new topic, but never loop the Eagle list automatically.
            self.routes.push_back(pin);
            self.roam_steps += 1;
            if (self.routes.len() < 3 || self.roam_steps.is_multiple_of(9))
                && let Some(seed) = self.take_seed()
            {
                if self.routes.len() >= 3 {
                    self.routes.pop_front();
                }
                self.frontier = Some(Frontier::Switch(seed));
            } else if let Some(next) = self.routes.pop_front() {
                self.frontier = Some(Frontier::Pin(next));
            }
        } else if self.branch_len >= self.prefs.direction.budget()
            && let Some(seed) = self.take_seed()
        {
            self.frontier = Some(Frontier::Switch(seed));
        } else {
            return;
        }
        self.candidates = 0;
    }
    fn index_visual(&mut self) {
        if self.avoid.entries().is_empty() {
            return;
        }
        for s in self.reserve.values() {
            if self.avoid.excludes(s) {
                self.visual.queue(s, true);
            }
        }
        for s in self.reserve.values() {
            self.visual.queue(s, false);
        }
    }
    fn learn(&mut self) {
        self.visual.gather(&self.avoid);
        if self.visual.extra.is_empty() {
            return;
        }
        if self
            .avoid
            .keep_samples(self.visual.extra.clone(), &self.groups)
            .is_err()
        {
            self.toast("Could not save similarity data.");
        }
        self.visual.rebuild(&self.avoid);
    }
    // Normal candidates can enter the queue directly. Reserve images must
    // come through the cache lottery, after all available normal replays.
    fn normal(&self, s: &Slide) -> bool {
        !self.avoid.excludes(s) && !self.visual.pending(s) && self.visual.tier(s) == Tier::Normal
    }
    // Count actual displays, not speculative downloads. Keep an immediate
    // repeat or a third match within eight frames as a playable fallback.
    fn cooling(&self, s: &Slide) -> bool {
        let Some(id) = self.visual.subject_id(s) else {
            return false;
        };
        self.recent_subjects.back() == Some(&Some(id))
            || self
                .recent_subjects
                .iter()
                .filter(|p| **p == Some(id))
                .nth(1)
                .is_some()
    }
    fn weight(&self, s: &Slide) -> f64 {
        self.avoid.cost(s) * self.visual.cost(s)
    }
    fn retire_route(&mut self) {
        self.candidates = 0;
        self.branch_len = 0;
        self.frontier = Some(
            self.take_seed()
                .map(Frontier::Switch)
                .or_else(|| self.routes.pop_front().map(Frontier::Pin))
                .unwrap_or(Frontier::Recommendations),
        );
    }
    fn remember_download(&mut self, slide: &Slide) {
        if let Source::Local(path) = &slide.source {
            self.cached_images.insert(path.clone());
            self.reserve.insert(path.clone(), slide.clone());
            if !self.avoid.entries().is_empty() {
                self.visual.queue(slide, false);
            }
            self.prune_due = true;
        }
    }
    fn poll_web(&mut self, cx: &mut Context<Self>) {
        if self.pending.is_none() {
            return;
        }
        let Some(handle) = &self.browser else { return };
        // Hold a successful reply only while its CPU embedding is pending. Never
        // delay or reinterpret an access decision and never launch an extra request.
        let (reply, until) = if let Some(r) = self.screening.take() {
            r
        } else {
            let reply = match handle.receive.try_recv() {
                Ok(r) if r.id == self.web_job => r,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.browser = None;
                    self.stop_web(AccessStop::RuntimeUnavailable, cx);
                    return;
                }
                _ => return,
            };
            if self.pending == Some(Pending::Reading)
                && !self.avoid.entries().is_empty()
                && let Ok(s) = &reply.result
            {
                self.visual.queue(s, true);
            }
            (reply, Instant::now() + Duration::from_secs(3))
        };
        if self.pending == Some(Pending::Reading)
            && Instant::now() < until
            && let Ok(s) = &reply.result
            && (self.visual.pending(s)
                || self.visual.feedback_pending(&self.avoid)
                || (self.indexing && !self.avoid.entries().is_empty()))
        {
            self.screening = Some((reply, until));
            return;
        }
        self.candidates = reply.candidates;
        let was = self.pending.take();
        if was == Some(Pending::LeavingBranch) {
            // Never apply a late image to the new branch. Access decisions still
            // belong to the whole session, even when the user has moved on.
            self.candidates = 0;
            match reply.result {
                Err(AccessStop::NeedsUser) => self.request(true, cx),
                Err(stop @ (AccessStop::Forbidden | AccessStop::RateLimited { .. })) => {
                    self.stop_web(stop, cx)
                }
                result => {
                    if let Ok(slide) = result {
                        if let Source::Local(path) = &slide.source {
                            self.displaced.insert(path.clone());
                        }
                        self.remember_download(&slide);
                    }
                    if matches!(self.frontier, Some(Frontier::Recommendations)) {
                        self.fill_web(cx);
                    } else {
                        self.request(false, cx);
                    }
                }
            }
            return;
        }
        // The first reply for the new branch ends the hand-off. Its fresh
        // frame wins over the old queue; discarded files remain unread.
        self.displaced.clear();
        match reply.result {
            Err(stop) if was == Some(Pending::Reading) && browser::transient_navigation(stop) => {
                // Keep the same pending pin, including a scheduled switch. A network
                // outage must not cause a burst of requests to different pages.
                self.retry_after = Some(Instant::now() + self.retry_delay);
                self.retry_delay = (self.retry_delay * 2).min(Duration::from_secs(300));
                if self.current.is_none() {
                    self.error = Some(self.status());
                }
                cx.notify();
            }
            Err(AccessStop::NeedsUser)
                if was == Some(Pending::SignIn)
                    && (!self.web_active || self.frontier.is_none()) =>
            {
                self.hold();
                self.toast("Browser closed");
                cx.notify();
            }
            Err(AccessStop::NeedsUser) if was == Some(Pending::Reading) => self.request(true, cx),
            Err(
                stop @ (AccessStop::NoRelated
                | AccessStop::TooSmall
                | AccessStop::ImageUnavailable
                | AccessStop::Http(404 | 410)
                | AccessStop::Home
                | AccessStop::PinChanged),
            ) if was == Some(Pending::Reading) => {
                if matches!(self.frontier, Some(Frontier::Recommendations)) {
                    self.feed_after = Some(Instant::now() + FEED_INTERVAL);
                    if self.current.is_none() {
                        self.error = Some(stop.label());
                    }
                }
                self.frontier = if self.prefs.direction == Direction::Roam {
                    Some(
                        self.routes
                            .pop_front()
                            .map(Frontier::Pin)
                            .unwrap_or(Frontier::Recommendations),
                    )
                } else {
                    Some(Frontier::Recommendations)
                };
                self.candidates = 0;
                cx.notify();
            }
            Err(stop) => self.stop_web(stop, cx),
            Ok(slide) => {
                self.retry_delay = FEED_INTERVAL;
                self.remember_download(&slide);
                if !slide
                    .pin
                    .as_ref()
                    .is_some_and(|pin| self.seen.insert(pin.clone()))
                {
                    self.stop_web(AccessStop::NoRelated, cx);
                    return;
                }
                match self.frontier.take() {
                    Some(Frontier::Switch(seed)) => {
                        if !self.history.viewed(&seed) && self.normal(&seed) {
                            self.deck.push(seed);
                        }
                        self.branch_len = 0;
                    }
                    Some(Frontier::Recommendations) => self.branch_len = 0,
                    _ => {}
                }
                // A manually displayed cache hit is history, never the search head.
                if let Some(pin) = slide.pin.clone() {
                    // A pin already displayed from cache can still lead to new
                    // related pins. Traverse it without queueing the picture again.
                    let queued = self.cursor.map_or(0, |i| i + 1);
                    let root = slide.related_to.clone().unwrap_or_else(|| pin.clone());
                    let count = self.supply.entry(root).or_default();
                    *count += 1;
                    let retire = exhausted(self.prefs.direction, *count);
                    let skip = !self.normal(&slide)
                        || self.cooling(&slide)
                        || self.visual.feedback_pending(&self.avoid)
                        || (self.indexing && !self.avoid.entries().is_empty())
                        || !accepts(self.weight(&slide), rand::random());
                    if skip {
                        self.deferred = history::content(&slide);
                    }
                    if !skip
                        && self.history.last(&slide) == 0
                        && !self.deck[queued..].iter().any(|s| history::same(s, &slide))
                    {
                        self.deck.push(slide);
                        self.branch_len += 1;
                    }
                    if skip {
                        // No rapid extra fetches to replace a downranked image.
                        self.pause_until = Some(Instant::now() + Duration::from_secs(2));
                    }
                    if retire || skip {
                        self.retire_route();
                    } else {
                        self.plan_route(pin);
                    }
                }
                if self.cursor.is_none() {
                    if self.deck.is_empty() {
                        self.start_cached(cx);
                    } else if self.desired.is_none() {
                        self.find_start(cx);
                    }
                } else if self.next_requested {
                    self.fulfill_next(cx);
                } else {
                    self.prefetch(cx);
                }
                cx.notify();
            }
        }
    }
    fn choose(&mut self, cx: &mut Context<Self>) {
        if self.selecting {
            return;
        }
        self.selecting = true;
        let files = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Open images or an image list".into()),
        });
        cx.spawn(async move |this, cx| {
            let answer = files.await;
            let _ = this.update(cx, |s, cx| {
                s.selecting = false;
                s.hold();
                match answer {
                    Ok(Ok(Some(paths))) => s.open_paths(paths, cx),
                    Ok(Err(_)) => s.fail("Could not select images.", cx),
                    _ => cx.notify(),
                }
            });
        })
        .detach();
    }
    fn open_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.reset_web();
        self.invalidate();
        self.browsing = true;
        self.panel = false;
        self.error = None;
        let generation = self.generation;
        let task = cx.background_executor().spawn(async move {
            let is_queue = paths.len() == 1
                && paths[0]
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"));
            let mut rows = if is_queue {
                load_deck(&paths[0])?
            } else {
                paths
                    .into_iter()
                    .filter_map(local_slide)
                    .collect::<Vec<_>>()
            };
            let (mut seeds, pool): (Vec<_>, Vec<_>) =
                rows.drain(..).partition(|s| s.related_to.is_none());
            if seeds.is_empty() {
                return Err("No readable images or starting point found.".to_string());
            }
            if is_queue {
                shuffle_seeds(&mut seeds);
            }
            Ok((seeds, pool))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                if s.generation != generation {
                    return;
                }
                match result {
                    Ok((seeds, pool)) => s.set_deck(seeds, pool, cx),
                    Err(message) => s.fail(message, cx),
                }
            });
        })
        .detach();
        cx.notify();
    }
    fn next_index(&self, delta: isize) -> Option<usize> {
        if self.deck.is_empty() {
            return None;
        }
        if self.web_active {
            let mut i = self.cursor.map_or(-1, |x| x as isize) + delta;
            let mut fallback = None;
            while i >= 0 && (i as usize) < self.deck.len() {
                let index = i as usize;
                let slide = &self.deck[index];
                if !self.bad.contains(&index) && self.normal(slide) {
                    if delta < 0 || !self.cooling(slide) {
                        return Some(index);
                    }
                    fallback.get_or_insert(index);
                }
                i += delta;
            }
            return fallback
                .filter(|_| !self.replays().any(|s| self.normal(s) && !self.cooling(s)));
        }
        let n = self.deck.len() as isize;
        let base = self
            .cursor
            .map_or(if delta > 0 { -1 } else { 0 }, |v| v as isize);
        (1..=n)
            .map(|i| (base + i * delta).rem_euclid(n) as usize)
            .find(|i| Some(*i) != self.cursor && !self.bad.contains(i))
    }
    fn prefetch(&mut self, cx: &mut Context<Self>) {
        if !self.loading
            && self.cache.is_none()
            && let Some(next) = self.next_index(1)
        {
            self.load(Some(next), self.deck[next].clone(), cx);
        }
    }
    fn can_advance(&self) -> bool {
        if self.next_index(1).is_some() {
            return true;
        }
        self.web_active
            && self.cursor.is_some()
            && self.stopped != Some(AccessStop::NeedsUser)
            && (self.stopped.is_none()
                || self.indexing
                || self.visual.working()
                || self.replays().next().is_some())
    }
    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.browsing || self.pending == Some(Pending::SignIn) {
            return;
        }
        if delta < 0 || !self.web_active {
            self.next_requested = false;
            if let Some(index) = self.next_index(delta) {
                self.jump(index, cx);
            }
        } else if self.can_advance() {
            self.next_requested = true;
            self.fulfill_next(cx);
            cx.notify();
        }
    }
    // Keep at most one outstanding press. A prepared live frame always wins.
    fn fulfill_next(&mut self, cx: &mut Context<Self>) {
        if !self.next_requested
            || self.desired.is_some()
            || self.panel
            || self.browsing
            || self.pending == Some(Pending::SignIn)
        {
            return;
        }
        if let Some(index) = self.next_index(1) {
            self.next_requested = false;
            self.jump(index, cx);
        } else if !self.loading
            && let Some(slide) = self.pick_replay()
        {
            self.load(None, slide, cx);
        } else if self.stopped.is_some()
            && !self.loading
            && !self.indexing
            && !self.visual.working()
        {
            self.next_requested = false;
        }
    }
    fn can_avoid(&self) -> bool {
        self.web_active
            && !self.panel
            && !self.browsing
            && !self.selecting
            && self.old.is_none()
            && self.desired.is_none()
            && self.cursor.is_some()
            && self.pending != Some(Pending::SignIn)
            && self.stopped != Some(AccessStop::NeedsUser)
            && self
                .current
                .as_ref()
                .is_some_and(|c| history::id(&c.slide).is_some() && !self.avoid.excludes(&c.slide))
    }
    fn avoid_current(&mut self, cx: &mut Context<Self>) {
        if !self.can_avoid() {
            return;
        }
        let (Some(frame), Some(cursor)) = (&self.current, self.cursor) else {
            return;
        };
        if self.avoid.add(&frame.slide, &self.groups).is_err() {
            self.toast("Could not save Avoid history.");
            cx.notify();
            return;
        }
        if let Some(path) = &frame.eagle_path
            && let Some(pin) = history::id(&frame.slide)
        {
            self.visual.eagle(pin.to_owned(), path);
        }
        self.visual.queue(&frame.slide, true);
        let origin = frame
            .slide
            .related_to
            .clone()
            .or_else(|| frame.slide.pin.clone());
        if self.avoid.entries().len() == 1 {
            self.index_visual();
        }
        self.learn();
        let until = Instant::now() + Duration::from_secs(8);
        self.undo_until = Some(until);
        self.toast = Some(("Avoided  ·  Undo (U)".into(), until));
        // No request or change of retry target after a refusal or network failure.
        if self.stopped.is_some() || self.retry_after.is_some() {
            self.step(1, cx);
            cx.notify();
            return;
        }

        self.routes.clear();
        self.roam_steps = 0;
        let bad = std::mem::take(&mut self.bad);
        self.invalidate();
        self.bad = bad.into_iter().filter(|i| *i <= cursor).collect();
        // Return unpainted roots for a fresh draw under the changed weights.
        // Drop the old decode queue, but keep its files unread in the cache.
        let mut dropped = self.deck.split_off(cursor + 1);
        if let Some(Frontier::Switch(seed)) = self.frontier.take() {
            dropped.push(seed);
        }
        for s in dropped {
            match &s.source {
                Source::Local(p) => {
                    self.displaced.insert(p.clone());
                }
                Source::Eagle(_) if self.history.last(&s) == 0 => {
                    if let Some(p) = &s.pin {
                        self.seen.remove(p);
                    }
                    self.seeds.push(s);
                }
                _ => {}
            }
        }
        self.web_generation = self.web_generation.wrapping_add(1);
        if self.pending == Some(Pending::Reading) {
            self.pending = Some(Pending::LeavingBranch);
        }
        self.candidates = 0;
        self.branch_len = 0;
        let blocked_root = self
            .seeds
            .iter()
            .position(|s| s.pin == origin)
            .map(|i| self.seeds.swap_remove(i));
        let next = self.take_seed();
        self.seeds.extend(blocked_root);
        if let Some(seed) = next {
            self.frontier = seed.pin.clone().map(Frontier::Pin);
            self.deck.push(seed);
            self.jump(cursor + 1, cx);
        } else {
            self.frontier = Some(Frontier::Recommendations);
            self.next_requested = true;
            self.fill_web(cx);
            self.fulfill_next(cx);
        }
        self.hold();
        cx.notify();
    }
    fn restore_avoid(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.avoid.remove(index, &self.groups).is_ok() {
            self.visual.rebuild(&self.avoid);
            self.undo_until = None;
            self.toast("Avoid undone");
        } else {
            self.toast("Could not update Avoid history.");
        }
        cx.notify();
    }
    fn undo_avoid(&mut self, cx: &mut Context<Self>) {
        if self.undo_until.is_some_and(|at| Instant::now() < at)
            && let Some(i) = self.avoid.entries().len().checked_sub(1)
        {
            self.restore_avoid(i, cx);
        }
    }
    fn queued_seed(&self) -> Option<usize> {
        let start = self.cursor? + 1;
        (start..self.deck.len()).find(|i| {
            !self.bad.contains(i)
                && self.normal(&self.deck[*i])
                && matches!(self.deck[*i].source, Source::Eagle(_))
                && !self.history.viewed(&self.deck[*i])
        })
    }
    fn can_change_seed(&self) -> bool {
        self.web_active
            && self.cursor.is_some()
            && !self.browsing
            && !self.selecting
            && self.desired.is_none()
            && !self.restricted()
            && self.stopped != Some(AccessStop::NeedsUser)
            && self.pending != Some(Pending::SignIn)
            && (self.queued_seed().is_some()
                || matches!(self.frontier, Some(Frontier::Switch(_)))
                || self.seeds.iter().rev().any(|s| {
                    s.pin.as_ref().is_some_and(|p| !self.seen.contains(p))
                        && self.normal(s)
                        && self.current.as_ref().is_none_or(|c| c.slide.pin != s.pin)
                })
                || self.alternate_seeds().next().is_some())
    }
    fn alternate_seeds(&self) -> impl Iterator<Item = &Slide> {
        let last = self.last_seed.as_ref();
        self.library.iter().filter(move |s| {
            self.normal(s)
                && s.pin.as_ref() != last
                && self.current.as_ref().is_none_or(|c| c.slide.pin != s.pin)
        })
    }
    // Only a manual shuffle can reuse Eagle starts. Automatic exhaustion still
    // switches to Pinterest recommendations rather than cycling the library.
    fn manual_seed(&mut self) -> Option<Slide> {
        self.seeds
            .retain(|s| self.current.as_ref().is_none_or(|c| c.slide.pin != s.pin));
        self.take_seed().or_else(|| {
            let mut pool: Vec<_> = self.alternate_seeds().cloned().collect();
            shuffle_seeds(&mut pool);
            let i = self.preferred_seed(&pool)?;
            Some(pool.swap_remove(i))
        })
    }
    fn change_seed(&mut self, cx: &mut Context<Self>) {
        if !self.can_change_seed() {
            return;
        }
        let Some(cursor) = self.cursor else { return };
        if self.current.is_none() {
            return;
        }
        self.routes.clear();
        self.roam_steps = 0;
        let queued = self.queued_seed();
        let start = cursor + 1;
        let end = queued.unwrap_or(self.deck.len());
        let old_bad = std::mem::take(&mut self.bad);
        self.invalidate();
        for slide in self.deck.drain(start..end) {
            if let Source::Local(path) = slide.source {
                self.displaced.insert(path);
            }
        }
        if queued.is_some() {
            self.displaced.clear();
        }
        for i in old_bad {
            if i < start {
                self.bad.insert(i);
            } else if i >= end {
                self.bad.insert(start + (i - end));
            }
        }
        if queued.is_none() {
            // A planned switch already owns its request. Promote it rather than
            // fetching the same page twice or consuming another library seed.
            let planned = matches!(self.frontier, Some(Frontier::Switch(_)));
            let seed = if let Some(Frontier::Switch(seed)) = self.frontier.take() {
                seed
            } else {
                let Some(seed) = self.manual_seed() else {
                    return;
                };
                seed
            };
            if !planned {
                self.web_generation = self.web_generation.wrapping_add(1);
                if self.pending == Some(Pending::Reading) {
                    self.pending = Some(Pending::LeavingBranch);
                }
            }
            self.frontier = seed.pin.clone().map(Frontier::Pin);
            self.deck.push(seed);
            self.branch_len = 0;
            self.candidates = 0;
            self.stopped = None;
            self.retry_after = None;
            self.retry_delay = FEED_INTERVAL;
        }
        self.hold();
        self.jump(start, cx);
        if queued.is_none()
            && self.pending.is_none()
            && matches!(self.frontier, Some(Frontier::Pin(_)))
        {
            self.request(false, cx);
        }
        cx.notify();
    }
    fn jump(&mut self, index: usize, cx: &mut Context<Self>) {
        self.desired = Some(index);
        if self.web_active {
            let slide = &self.deck[index];
            if (self.indexing && !self.avoid.entries().is_empty())
                || self.visual.feedback_pending(&self.avoid)
                || self.visual.pending(slide)
                || self.visual.screen_seed(slide, &self.eagle)
            {
                return;
            }
            if !self.playable(slide) {
                self.skip_filtered(index, cx);
                return;
            }
        }
        if self.cache.as_ref().is_some_and(|(i, _)| *i == index) {
            let (_, ready) = self.cache.take().unwrap();
            self.show(index, ready, false, cx);
        } else if !self.loading {
            self.load(Some(index), self.deck[index].clone(), cx);
        }
    }
    // Repeat the decision at commit time: feedback can change during a decode.
    fn playable(&self, slide: &Slide) -> bool {
        if self.avoid.excludes(slide)
            || self.visual.pending(slide)
            || self.visual.feedback_pending(&self.avoid)
        {
            return false;
        }
        match self.visual.tier(slide) {
            Tier::Blocked => false,
            Tier::Reserve => {
                matches!(slide.source, Source::Local(_)) && !self.replays().any(|s| self.normal(s))
            }
            Tier::Normal => true,
        }
    }
    fn skip_filtered(&mut self, index: usize, cx: &mut Context<Self>) {
        self.desired = None;
        self.cache = None;
        if index + 1 == self.deck.len() && matches!(self.deck[index].source, Source::Eagle(_)) {
            self.deck.pop();
            if !self.restricted() && self.stopped.is_none() {
                self.retire_route();
            }
        }
        if self.cursor.is_none() {
            if let Some(next) = self.next_index(1) {
                self.jump(next, cx);
            } else {
                self.start_cached(cx);
            }
        } else {
            self.next_requested = true;
            self.fulfill_next(cx);
        }
        self.fill_web(cx);
        cx.notify();
    }
    fn start_cached(&mut self, cx: &mut Context<Self>) {
        if self.web_active
            && self.cursor.is_none()
            && self.deck.is_empty()
            && !self.seen.is_empty()
            && !self.browsing
            && !self.panel
            && self.stopped.is_none()
            && self.pending != Some(Pending::SignIn)
            && let Some(first) = self.pick_replay()
        {
            self.deck.push(first);
            self.jump(0, cx);
        }
    }
    fn replays(&self) -> impl Iterator<Item = &Slide> {
        self.reserve.values().filter(|slide| {
            !(self.pending.is_some() && matches!(&slide.source,Source::Local(path) if self.displaced.contains(path)))
                && !self.avoid.excludes(slide)
                && !self.visual.pending(slide)
                && self.visual.tier(slide) != Tier::Blocked
                && self.current.as_ref().is_none_or(|current| !history::same(&current.slide,slide))
                && !matches!(&self.frontier,Some(Frontier::Switch(seed)) if history::same(seed,slide))
        })
    }
    fn pick_replay(&self) -> Option<Slide> {
        // A partial index could falsely signal the end of a shuffle cycle.
        if self.indexing {
            return None;
        }
        let cap = match self.prefs.direction {
            Direction::Roam => 3,
            Direction::Balanced => 6,
            Direction::Deep => usize::MAX,
        };
        let mut recent = HashMap::<&str, usize>::new();
        for root in &self.recent_supply {
            *recent.entry(root).or_default() += 1;
        }
        // Keep an overrepresented source in reserve when there is no alternative.
        let allowed = |s: &Slide| {
            !(self.deferred.is_some() && history::content(s) == self.deferred)
                && s.related_to
                    .as_deref()
                    .is_none_or(|id| recent.get(id).copied().unwrap_or_default() < cap)
        };
        // A clean replay beats a withheld first view. Never use an unfinished
        // embedding as a neutral vote, even when the fresh pool is empty.
        if self.visual.feedback_pending(&self.avoid) {
            return None;
        }
        self.history.weighted(self.replays(), |s| {
            let limited = !allowed(s);
            (
                if self.visual.tier(s) == Tier::Reserve {
                    history::Priority::Reserve
                } else if self.cooling(s) {
                    history::Priority::Cooldown
                } else {
                    history::Priority::Regular
                },
                limited,
                self.weight(s),
            )
        })
    }
    fn bridge(&mut self, cx: &mut Context<Self>) {
        let prior = self.pick_replay();
        self.hold();
        if let Some(slide) = prior {
            self.load(None, slide, cx);
        } else {
            // Don't make the very first real pin wait another entire interval.
            self.due = Instant::now() + Duration::from_millis(250);
        }
    }
    // None decodes a fallback. Only commit it if no live pin won the race.
    fn load(&mut self, index: Option<usize>, slide: Slide, cx: &mut Context<Self>) {
        let source = slide.source.clone();
        let generation = self.generation;
        self.loading = true;
        let eagle = self.eagle.clone();
        let skip_small = self.prefs.skip_small;
        let task = cx
            .background_executor()
            .spawn(async move { decode(slide, &eagle, skip_small) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                if s.generation != generation {
                    return;
                }
                s.loading = false;
                match (index, result) {
                    (Some(index), Ok(ready)) if s.desired == Some(index) => {
                        s.show(index, ready, false, cx);
                        return;
                    }
                    (None, Ok(ready)) => {
                        if s.desired.is_none()
                            && s.next_index(1).is_none()
                            && !s.panel
                            && (s.next_requested || !s.frozen())
                            && s.pending != Some(Pending::SignIn)
                            && s.stopped != Some(AccessStop::NeedsUser)
                            && s.cursor.is_some()
                        {
                            s.next_requested = false;
                            if s.frontier.is_none() {
                                s.frontier =
                                    s.deck.last().and_then(|r| r.pin.clone()).map(Frontier::Pin);
                            }
                            // Both automatic and manual cache frames belong in navigation
                            // history, but neither advances the live search frontier.
                            let rollover = s.history.viewed(&ready.slide);
                            s.deck.push(ready.slide.clone());
                            s.show(s.deck.len() - 1, ready, rollover, cx);
                            return;
                        }
                    }
                    (None, Err(_)) => {
                        if let Source::Local(p) = &source {
                            s.reserve.remove(p);
                        }
                        s.bad.extend(
                            s.deck
                                .iter()
                                .enumerate()
                                .filter(|(_, r)| r.source == source)
                                .map(|(i, _)| i),
                        );
                    }
                    (Some(index), Ok(ready)) => s.cache = Some((index, ready)),
                    (Some(index), Err(message)) => {
                        s.bad.insert(index);
                        if s.desired == Some(index) {
                            s.desired = None;
                            if s.web_active && s.next_index(1).is_none() && s.cursor.is_none() {
                                s.append_seed();
                            }
                            if let Some(next) = s.next_index(1) {
                                s.jump(next, cx);
                            } else {
                                s.fail(message, cx);
                            }
                            return;
                        }
                    }
                }
                if let Some(next) = s.desired {
                    s.jump(next, cx);
                } else if s.next_requested {
                    s.fulfill_next(cx);
                } else {
                    s.prefetch(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn show(&mut self, index: usize, now: Displayed, rollover: bool, cx: &mut Context<Self>) {
        if self.web_active && !self.playable(&now.slide) {
            self.skip_filtered(index, cx);
            return;
        }
        if self.web_active && self.history.record(&now.slide, rollover).is_err() {
            self.toast("Could not save viewing history.");
        }
        if let Some(pin) = &now.slide.pin {
            if matches!(now.slide.source, Source::Eagle(_)) {
                self.last_seed = Some(pin.clone());
            }
        }
        if self.web_active {
            self.recent_subjects
                .push_back(self.visual.subject_id(&now.slide));
            if self.recent_subjects.len() > 8 {
                self.recent_subjects.pop_front();
            }
        }
        self.recent_supply
            .push_back(now.slide.related_to.clone().unwrap_or_default());
        if self.recent_supply.len() > 12 {
            self.recent_supply.pop_front();
        }
        self.deferred = None;
        let previous = self.current.replace(now);
        self.old = previous.map(|p| (p.image, Instant::now()));
        self.cursor = Some(index);
        self.desired = None;
        self.cache = None;
        self.error = None;
        self.hold();
        self.fill_web(cx);
        if self.next_requested {
            self.fulfill_next(cx);
        } else {
            self.prefetch(cx);
        }
        cx.notify();
    }
    fn in_eagle(&self, slide: &Slide) -> bool {
        match &slide.source {
            Source::Eagle(_) => true,
            Source::Local(path) => {
                self.saved.contains(path)
                    || slide
                        .pin
                        .as_ref()
                        .is_some_and(|p| self.registered.contains(p))
            }
            Source::Demo(_) => false,
        }
    }
    fn can_save(&self) -> bool {
        if self.saving || self.old.is_some() {
            return false;
        }
        self.current
            .as_ref()
            .is_some_and(|p| matches!(p.slide.source, Source::Local(_)) && !self.in_eagle(&p.slide))
    }
    fn save(&mut self, cx: &mut Context<Self>) {
        if !self.can_save() {
            return;
        }
        let slide = self.current.as_ref().unwrap().slide.clone();
        let pin = slide.pin.clone();
        let Source::Local(path) = slide.source.clone() else {
            return;
        };
        let eagle = self.eagle.clone();
        self.saving = true;
        let task = cx
            .background_executor()
            .spawn(async move { eagle.save(&slide) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.saving = false;
                match result {
                    Ok(_) => {
                        s.saved.insert(path);
                        let mut message = "Saved to Eagle";
                        if let Some(pin) = pin {
                            if s.web_active && s.avoid.saved(&pin, &s.groups).is_err() {
                                message = "Saved to Eagle. Could not record preference.";
                            }
                            s.registered.insert(pin);
                        }
                        s.toast(message);
                    }
                    Err(message) => s.toast(message),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn update_settings(&mut self) {
        if let Err(message) = self.prefs.store(self.launch.settings.as_deref()) {
            self.toast(message);
        }
        self.hold();
    }
    fn direction(&mut self, direction: Direction, cx: &mut Context<Self>) {
        if self.prefs.direction == direction {
            return;
        }
        self.routes.clear();
        self.roam_steps = 0;
        self.prefs.direction = direction;
        self.update_settings();
        if self.web_active {
            self.toast("Applies to the next search");
            cx.notify();
            return;
        }
        self.invalidate();
        self.deck = route(&self.seeds, &self.pool, direction);
        self.cursor = self
            .current
            .as_ref()
            .and_then(|current| self.deck.iter().position(|s| s == &current.slide));
        if self.current.is_some() {
            self.prefetch(cx);
        }
        cx.notify();
    }
    fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        self.next_requested = false;
        self.limits = None;
        self.updates.open = false;
        self.avoid_page = None;
        self.panel = !self.panel;
        self.over_controls = false;
        self.hold();
        cx.notify();
    }
    fn key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if event.is_held || self.updates.restarting {
            return;
        }
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        if mods.control && key == "o" {
            self.choose(cx);
            return;
        }
        if mods.control && key == "s" {
            self.save(cx);
            return;
        }
        if mods.control && key == "," {
            self.toggle_panel(cx);
            return;
        }
        if mods.control || mods.alt || mods.platform {
            return;
        }
        match key {
            "f11" => w.toggle_fullscreen(),
            "f2" => self.toggle_panel(cx),
            "p" => self.open_pin(cx),
            "e" if !self.panel => self.change_seed(cx),
            "a" if !self.panel => self.avoid_current(cx),
            "u" if !self.panel => self.undo_avoid(cx),
            "escape" if self.updates.open => {
                self.updates.open = false;
                cx.notify();
            }
            "escape" if self.avoid_page.is_some() => {
                self.avoid_page = None;
                cx.notify();
            }
            "l" => self.request(true, cx),
            "r" => self.retry(cx),
            "s" if !self.panel => self.save(cx),
            "escape" if self.limits.is_some() => {
                self.limits = None;
                cx.notify();
            }
            "escape" if self.panel => self.toggle_panel(cx),
            "escape" if w.is_fullscreen() => w.toggle_fullscreen(),
            "left" if !self.panel => self.step(-1, cx),
            "right" if !self.panel => self.step(1, cx),
            "space"
                if !self.panel
                    && self.current.as_ref().is_some_and(|c| {
                        self.web_active || !matches!(c.slide.source, Source::Eagle(_))
                    }) =>
            {
                self.paused = !self.paused;
                self.hold();
                self.toast(if self.paused { "Paused" } else { "Playing" });
                cx.notify();
            }
            _ => {}
        }
    }
    fn open_pin(&self, cx: &mut Context<Self>) {
        if let Some(frame) = &self.current
            && !matches!(frame.slide.source, Source::Demo(_))
            && let Some(pin) = &frame.slide.pin
        {
            cx.open_url(pin);
        }
    }
    fn limits_panel(&self, prefs: Settings, cx: &mut Context<Self>) -> Div {
        let days = [
            (1, "1 day"),
            (7, "7 days"),
            (30, "30 days"),
            (0, "No limit"),
        ]
        .map(|(n, text)| {
            button(text, true, n == prefs.cache_days)
                .id(("days", n as usize))
                .flex_1()
                .h(px(44.))
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(p) = s.limits.as_mut() {
                        p.cache_days = n;
                    }
                    cx.notify();
                }))
        });
        let sizes = [
            (128, "128 MB"),
            (256, "256 MB"),
            (512, "512 MB"),
            (1024, "1 GB"),
            (5120, "5 GB"),
            (0, "No limit"),
        ]
        .map(|(n, text)| {
            button(text, true, n == prefs.cache_mib)
                .id(("size", n as usize))
                .px(px(2.))
                .flex_1()
                .h(px(44.))
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(p) = s.limits.as_mut() {
                        p.cache_mib = n;
                    }
                    cx.notify();
                }))
        });
        div()
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x000000ac))
            .child(
                div()
                    .w(px(490.))
                    .max_w_full()
                    .bg(rgb(PANEL))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .rounded_lg()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(div().text_lg().text_color(rgb(TEXT)).child("Image cache"))
                    .child(label("Keep images for"))
                    .child(div().flex().gap(px(6.)).children(days))
                    .child(label("Storage limit"))
                    .child(div().flex().gap(px(6.)).children(sizes))
                    .child(label("Only cached images are removed, oldest first."))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(button("Cancel", true, false).flex_1().h(px(44.)).on_click(
                                cx.listener(|s, _, _, cx| {
                                    s.limits = None;
                                    cx.notify();
                                }),
                            ))
                            .child(button("Apply", true, true).flex_1().h(px(44.)).on_click(
                                cx.listener(move |s, _, _, cx| {
                                    let mut updated = s.prefs;
                                    updated.cache_days = prefs.cache_days;
                                    updated.cache_mib = prefs.cache_mib;
                                    match updated.store(s.launch.settings.as_deref()) {
                                        Ok(()) => {
                                            s.prefs = updated;
                                            s.limits = None;
                                            s.prune_due = true;
                                        }
                                        Err(message) => s.toast(message),
                                    }
                                    cx.notify();
                                }),
                            )),
                    ),
            )
    }
    fn avoid_panel(&self, page: usize, height: Pixels, cx: &mut Context<Self>) -> Div {
        // Keep the tabs below the native caption buttons at minimum window size.
        let per_page = if height >= px(520.) {
            5
        } else if height >= px(476.) {
            4
        } else {
            3
        };
        let entries = self.avoid.entries();
        let topics = self.visual.summary();
        let tags = &self.avoid.tags;
        let view = self.avoid_view;
        let (n, info) = match view {
            AvoidView::Topics => {
                let (mut blocked, mut held) = (0, 0);
                for s in self.reserve.values().filter(|s| !self.avoid.excludes(s)) {
                    match self.visual.tier(s) {
                        Tier::Blocked => blocked += 1,
                        Tier::Reserve => held += 1,
                        Tier::Normal => {}
                    }
                }
                (
                    topics.len(),
                    format!(
                        "{} · Cache: {blocked} blocked, {held} in reserve",
                        self.visual.status(&self.avoid)
                    ),
                )
            }
            AvoidView::Tags => (
                tags.len(),
                "Changes apply to all images with the same Eagle tag.".into(),
            ),
            AvoidView::History => (
                entries.len(),
                "Undo also removes the pin from your exclusion list.".into(),
            ),
        };
        let cell = |text: String, width: f32| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .w(px(width))
                .flex_shrink_0()
                .child(text)
        };
        let (subject, number, level) = match view {
            AvoidView::Topics => ("Subject (estimated)", "Count", "Strength"),
            AvoidView::Tags => ("Eagle tag", "Matches", "Status"),
            AvoidView::History => ("Subject (estimated)", "Order", ""),
        };
        let pages = n.div_ceil(per_page).max(1);
        let page = page.min(pages - 1);
        let more = page + 1 < pages;
        let tabs = [
            (AvoidView::Topics, "Subjects", topics.len()),
            (AvoidView::Tags, "Tags", tags.len()),
            (AvoidView::History, "History", entries.len()),
        ]
        .map(|(which, name, total)| {
            button(format!("{name}  {total}"), true, view == which)
                .h(px(44.))
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.avoid_page = Some(0);
                    s.avoid_view = which;
                    cx.notify();
                }))
        });
        let rows = (page * per_page..n.min((page + 1) * per_page))
            .map(|i| {
                let (title, count, state, key, paused) = match view {
                    AvoidView::Topics => {
                        let d = &topics[i];
                        (
                            d.title.clone(),
                            if d.active > 0 && d.active < d.total {
                                format!("{}/{}", d.active, d.total)
                            } else {
                                d.total.to_string()
                            },
                            d.strength(),
                            d.keys.clone(),
                            d.active == 0,
                        )
                    }
                    AvoidView::Tags => {
                        let (tag, hits) = &tags[i];
                        let off = self.avoid.exempt(tag);
                        (
                            tag.clone(),
                            hits.to_string(),
                            if off { "Off" } else { "On" },
                            vec![tag.clone()],
                            off,
                        )
                    }
                    AvoidView::History => {
                        let e = &entries[n - 1 - i];
                        let order = if i == 0 {
                            "Latest".to_owned()
                        } else {
                            format!("{i} back")
                        };
                        (
                            self.visual.history_title(&e.pin),
                            order,
                            "",
                            vec![e.pin.clone()],
                            false,
                        )
                    }
                };
                let ink = if paused { MUTED } else { TEXT };
                div()
                    .flex()
                    .items_center()
                    .h(px(44.))
                    .text_sm()
                    .text_color(rgb(ink))
                    .child(div().flex_1().min_w(px(0.)).truncate().child(title))
                    .child(cell(count, 62.))
                    .child(cell(state.into(), 58.))
                    .child(
                        button(
                            if paused {
                                "Enable"
                            } else if view == AvoidView::History {
                                "Undo"
                            } else {
                                "Disable"
                            },
                            true,
                            false,
                        )
                        .id(("avoid-rule", i))
                        .w(px(76.))
                        .flex_shrink_0()
                        .h(px(44.))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if view == AvoidView::History {
                                if let Some(index) =
                                    s.avoid.entries().iter().position(|e| e.pin == key[0])
                                {
                                    s.restore_avoid(index, cx);
                                }
                            } else if s
                                .avoid
                                .set_paused(&key, view == AvoidView::Tags, !paused, &s.groups)
                                .is_ok()
                            {
                                s.visual.rebuild(&s.avoid);
                            } else {
                                s.toast("Could not save Avoid changes.");
                            }
                            cx.notify();
                        })),
                    )
            })
            .collect::<Vec<_>>();
        let empty = match view {
            AvoidView::Topics => "No subjects to show",
            AvoidView::Tags => "No tags to show",
            AvoidView::History => "No Avoid history yet",
        };
        div()
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x000000ac))
            .child(
                div()
                    .w(px(566.))
                    .max_w_full()
                    .bg(rgb(PANEL))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .rounded_lg()
                    .p(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .flex()
                            .gap(px(16.))
                            .items_center()
                            .child("Avoid history")
                            .child(label(format!("{} / {}", page + 1, pages))),
                    )
                    .child(div().grid().grid_cols(3).gap(px(6.)).children(tabs))
                    .child(label(info))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .text_color(rgb(MUTED))
                            .text_xs()
                            .child(div().flex_1().child(subject))
                            .child(cell(number.into(), 62.))
                            .child(cell(level.into(), 58.))
                            .child(cell("Action".into(), 76.)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .h(px(44. * per_page as f32))
                            .children(rows)
                            .when(n == 0, |d| {
                                d.justify_center().items_center().child(label(empty))
                            }),
                    )
                    .child(label(if view == AvoidView::History {
                        "Undo removes this exclusion and its effect on similar images."
                    } else {
                        if view == AvoidView::Topics
                            && topics.iter().any(|r| r.active > 0 && r.active < r.total)
                        {
                            "Partial: active / total. Disable turns off the entire row."
                        } else {
                            "Disabling a rule keeps the original pins excluded."
                        }
                    }))
                    .child(
                        div().grid().grid_cols(3).gap(px(6.)).children([
                            button("Previous", page > 0, false)
                                .h(px(44.))
                                .when(page > 0, |d| {
                                    d.on_click(cx.listener(move |s, _, _, cx| {
                                        s.avoid_page = Some(page - 1);
                                        cx.notify();
                                    }))
                                }),
                            button("Next", more, false).h(px(44.)).when(more, |d| {
                                d.on_click(cx.listener(move |s, _, _, cx| {
                                    s.avoid_page = Some(page + 1);
                                    cx.notify();
                                }))
                            }),
                            button("Back to settings", true, false).h(px(44.)).on_click(
                                cx.listener(|s, _, _, cx| {
                                    s.avoid_page = None;
                                    cx.notify();
                                }),
                            ),
                        ]),
                    ),
            )
    }
    fn update_panel(&self, cx: &mut Context<Self>) -> Div {
        let u = &self.updates;
        let ready = u.ready.is_some();
        let can_check = !u.busy() && !ready;
        let download = can_check && u.available();
        let restart = ready
            && !u.busy()
            && !self.saving
            && !self.selecting
            && self.pending != Some(Pending::SignIn);
        let model = match self.clip_ok {
            None => "CLIP: Checking…",
            Some(true) => "CLIP: Ready · Built in, runs on CPU",
            Some(false) => "CLIP unavailable · Using tags and exact pins only",
        };
        div()
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x000000ac))
            .child(
                div()
                    .w(px(466.))
                    .max_w_full()
                    .bg(rgb(PANEL))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .rounded_lg()
                    .p(px(18.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(format!("pinterestDigger   v{}", update::CURRENT))
                    .child(label(u.message.clone()))
                    .child(
                        div().grid().grid_cols(3).gap(px(6.)).children([
                            button("Check for updates", can_check, false)
                                .h(px(44.))
                                .when(can_check, |d| {
                                    d.on_click(cx.listener(|s, _, _, cx| {
                                        s.updates.check(true);
                                        cx.notify();
                                    }))
                                }),
                            button("Download", download, download)
                                .h(px(44.))
                                .when(download, |d| {
                                    d.on_click(cx.listener(|s, _, _, cx| {
                                        s.updates.download();
                                        cx.notify();
                                    }))
                                }),
                            button("Restart to apply", restart, restart)
                                .h(px(44.))
                                .when(restart, |d| {
                                    d.on_click(cx.listener(|s, _, _, cx| {
                                        if !s.saving
                                            && !s.selecting
                                            && s.pending != Some(Pending::SignIn)
                                        {
                                            s.updates.restart();
                                            cx.notify();
                                        }
                                    }))
                                }),
                        ]),
                    )
                    .child(label("Downloading won’t restart the app."))
                    .child("Image similarity")
                    .child(label(model))
                    .child(label(if self.clip_ok == Some(false) {
                        "Check Windows Update."
                    } else {
                        "No local LLM installation needed."
                    }))
                    .child(button("Back to settings", true, false).h(px(44.)).on_click(
                        cx.listener(|s, _, _, cx| {
                            s.updates.open = false;
                            cx.notify();
                        }),
                    )),
            )
    }
    fn update_settings_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let text = if self.updates.ready.is_some() {
            "Restart to apply".to_string()
        } else if self.updates.available() {
            "Update available".to_string()
        } else {
            format!("v{} · Updates", update::CURRENT)
        };
        button(text, true, self.updates.available())
            .h(px(44.))
            .on_click(cx.listener(|s, _, _, cx| {
                s.updates.open = true;
                if s.clip_ok.is_none() {
                    let task = cx.background_executor().spawn(async { visual::probe() });
                    cx.spawn(async move |this, cx| {
                        let ok = task.await;
                        let _ = this.update(cx, |s, cx| {
                            s.clip_ok = Some(ok);
                            cx.notify();
                        });
                    })
                    .detach();
                }
                cx.notify();
            }))
    }
    fn settings_panel(&self, w: &Window, cx: &mut Context<Self>) -> Div {
        if self.updates.open {
            return self.update_panel(cx);
        }
        if let Some(page) = self.avoid_page {
            return self.avoid_panel(page, w.viewport_size().height, cx);
        }
        if let Some(prefs) = self.limits {
            return self.limits_panel(prefs, cx);
        }
        let fullscreen = w.is_fullscreen();
        let op =
            |label, f: fn(&mut Self, &mut Window, &mut Context<Self>), cx: &mut Context<Self>| {
                button(label, true, false).on_click(cx.listener(move |s, _, w, cx| f(s, w, cx)))
            };
        let speeds = Settings::SPEEDS.map(|seconds| {
            button(format!("{seconds} s"), true, self.prefs.seconds == seconds).on_click(
                cx.listener(move |s, _, _, cx| {
                    s.prefs.seconds = seconds;
                    s.update_settings();
                    cx.notify();
                }),
            )
        });
        let directions = [
            (Direction::Deep, "Deep"),
            (Direction::Balanced, "Balanced"),
            (Direction::Roam, "Roam"),
        ]
        .map(|(d, label)| {
            button(label, true, self.prefs.direction == d)
                .on_click(cx.listener(move |s, _, _, cx| s.direction(d, cx)))
        });
        let pin = self
            .current
            .as_ref()
            .and_then(|p| p.slide.pin.clone())
            .filter(|_| {
                !matches!(
                    self.current.as_ref().map(|p| &p.slide.source),
                    Some(Source::Demo(_))
                )
            });
        div()
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x000000ac))
            .child(
                div()
                    .w(px(490.))
                    .max_w_full()
                    .bg(rgb(PANEL))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .rounded_lg()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(div().text_lg().text_color(rgb(TEXT)).child("Settings"))
                            .child(
                                button("Avoid history", true, false)
                                    .px(px(7.))
                                    .h(px(44.))
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.avoid_view = AvoidView::Topics;
                                        s.avoid_page = Some(0);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                button(
                                    if self.prefs.show_cache {
                                        "Hover info: On"
                                    } else {
                                        "Hover info: Off"
                                    },
                                    true,
                                    self.prefs.show_cache,
                                )
                                .px(px(7.))
                                .min_h(px(44.))
                                .on_click(cx.listener(
                                    |s, _, _, cx| {
                                        s.prefs.show_cache = !s.prefs.show_cache;
                                        s.update_settings();
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                button("Cache limits", true, false)
                                    .px(px(7.))
                                    .h(px(44.))
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.limits = Some(s.prefs);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                icon_button(
                                    "settings-dismiss",
                                    Icon::Close,
                                    "Close settings (Esc)",
                                    Tone::Chrome,
                                )
                                .on_click(cx.listener(|s, _, _, cx| s.toggle_panel(cx))),
                            ),
                    )
                    .child(label("Time per image"))
                    .child(div().grid().grid_cols(4).gap(px(6.)).children(speeds))
                    .child(label("Exploration"))
                    .child(div().grid().grid_cols(3).gap(px(6.)).children(directions))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(label("Min. size: 960 × 480 px (either orientation)"))
                            .child(
                                button(
                                    if self.prefs.skip_small {
                                        "Skip small images"
                                    } else {
                                        "Show small images"
                                    },
                                    true,
                                    self.prefs.skip_small,
                                )
                                .on_click(cx.listener(
                                    |s, _, _, cx| {
                                        s.prefs.skip_small = !s.prefs.skip_small;
                                        s.update_settings();
                                        if s.stopped == Some(AccessStop::TooSmall) {
                                            s.retry(cx);
                                        } else if matches!(
                                            s.current.as_ref().map(|f| &f.slide.source),
                                            Some(Source::Eagle(_))
                                        ) {
                                            s.connect(cx);
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(5.))
                            .child(
                                label(format!("Pinterest · {}", self.status()))
                                    .min_w(px(0.))
                                    .truncate(),
                            )
                            .child(self.update_settings_button(cx).flex_shrink_0()),
                    )
                    .child(div().grid().grid_cols(3).gap(px(6.)).children([
                        op("Start from Eagle", |s, _, cx| s.connect(cx), cx),
                        op("Open images", |s, _, cx| s.choose(cx), cx),
                        op("Play demo", |s, _, cx| s.demo(cx), cx),
                    ]))
                    .child(
                        div().grid().grid_cols(3).gap(px(6.)).children([
                            op(
                                if fullscreen {
                                    "Exit full screen"
                                } else {
                                    "Full screen"
                                },
                                |_, w, _| w.toggle_fullscreen(),
                                cx,
                            ),
                            button(
                                if self.web_active {
                                    "Sign in (L)"
                                } else {
                                    "Open pin"
                                },
                                (pin.is_some() || self.web_active)
                                    && !self.restricted()
                                    && self.pending.is_none(),
                                false,
                            )
                            .on_click(cx.listener(|s, _, _, cx| {
                                if s.web_active {
                                    s.request(true, cx)
                                } else {
                                    s.open_pin(cx)
                                }
                            })),
                            button(
                                "Resume (R)",
                                self.stopped.is_some() && !self.restricted(),
                                false,
                            )
                            .on_click(cx.listener(|s, _, _, cx| s.retry(cx))),
                        ]),
                    ),
            )
    }
}

fn label(text: impl Into<SharedString>) -> Div {
    div().text_color(rgb(MUTED)).text_sm().child(text.into())
}
fn button(text: impl Into<SharedString>, enabled: bool, active: bool) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(text.clone())
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(46.))
        .min_h(px(34.))
        .px(px(10.))
        .border_1()
        .border_color(rgb(if active { 0xb2a89a } else { BORDER }))
        .rounded_md()
        .text_sm()
        .text_color(rgb(if enabled { TEXT } else { 0x82807a }))
        .bg(rgb(if active { 0x3e3831 } else { 0x242323 }))
        .when(enabled, |d| {
            d.cursor_pointer().hover(|d| d.bg(rgb(0x45423e)))
        })
        .child(text)
}
fn layer(image: Arc<RenderImage>, opacity: f32, viewport: Size<Pixels>, scale: f32) -> Div {
    let physical = image.size(0);
    let fitted = ObjectFit::Contain
        .get_bounds(Bounds::new(point(px(0.), px(0.)), viewport), physical)
        .size;
    let factor = (px(u32::from(physical.width) as f32 / scale) / fitted.width)
        .min(px(u32::from(physical.height) as f32 / scale) / fitted.height)
        .min(1.0);
    let fitted = size(fitted.width * factor, fitted.height * factor);
    div()
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(BLACK))
        .opacity(opacity)
        .child(
            img(image)
                .w(fitted.width)
                .h(fitted.height)
                .flex_none()
                .object_fit(ObjectFit::Fill),
        )
}
fn caption_controls(maximized: bool, hwnd: usize) -> Div {
    rail()
        .absolute()
        .top(px(12.))
        .right(px(12.))
        .child(
            icon_button("caption-min", Icon::Minimize, "Minimize", Tone::Chrome)
                .on_click(|_, w, _| w.minimize_window()),
        )
        .child(
            icon_button(
                "caption-max",
                if maximized {
                    Icon::Restore
                } else {
                    Icon::Maximize
                },
                if maximized { "Restore" } else { "Maximize" },
                Tone::Chrome,
            )
            .on_click(move |_, w, _| {
                if w.is_maximized() {
                    restore_window(hwnd)
                } else {
                    w.zoom_window()
                }
            }),
        )
        .child(
            icon_button("caption-close", Icon::Close, "Close", Tone::Chrome)
                .on_click(|_, w, _| w.remove_window()),
        )
}

impl Render for Viewer {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut window = div()
            .id("viewer")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(BLACK))
            .text_color(rgb(TEXT))
            .font_family("Segoe UI")
            .on_key_down(cx.listener(Self::key))
            .on_hover(cx.listener(|s, over: &bool, _, cx| {
                // An occluding child rail can unhover the root without leaving the
                // window. Keep it mounted until a native pointer exit is confirmed.
                s.update_hover(pointer_inside(s.hwnd, *over || s.inside), cx);
            }))
            .capture_any_mouse_down(cx.listener(|s, event: &MouseDownEvent, _, cx| {
                if event.button == MouseButton::Right {
                    s.toggle_panel(cx);
                }
            }));
        if let Some(current) = &self.current {
            if let Some((old, start)) = &self.old {
                let t = (start.elapsed().as_secs_f32() / FADE.as_secs_f32()).clamp(0., 1.);
                let opacity = t * t * (3. - 2. * t);
                if t < 1. {
                    w.request_animation_frame();
                }
                window = window
                    .child(layer(old.clone(), 1., w.viewport_size(), w.scale_factor()))
                    .child(layer(
                        current.image.clone(),
                        opacity,
                        w.viewport_size(),
                        w.scale_factor(),
                    ));
            } else {
                window = window.child(layer(
                    current.image.clone(),
                    1.,
                    w.viewport_size(),
                    w.scale_factor(),
                ));
            }
            if !self.panel && !w.is_fullscreen() && !w.is_maximized() {
                window = window.child(
                    div()
                        .id("image-drag")
                        .absolute()
                        .size_full()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, event: &MouseDownEvent, w, _| {
                                s.drag_origin =
                                    drag_origin(s.hwnd, event.position, w.scale_factor());
                            }),
                        )
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|s, _, _, _| s.drag_origin = None),
                        )
                        .on_mouse_move(cx.listener(|s, event: &MouseMoveEvent, w, _| {
                            if !event.dragging() {
                                s.drag_origin = None;
                                return;
                            }
                            if let Some(start) = s.drag_origin {
                                move_native_window(s.hwnd, start, event.position, w.scale_factor());
                            }
                        })),
                );
            }
            if !self.panel && self.inside {
                if self.prefs.show_cache && self.web_active {
                    let status = format!(
                        "{}×{}  ·  {} cached  ·  {}",
                        current.original.0,
                        current.original.1,
                        self.cached_images.len(),
                        self.hover_status()
                    );
                    window = window.child(
                        div()
                            .absolute()
                            .left(px(12.))
                            .bottom(px(76.))
                            .bg(rgba(0x121212dc))
                            .rounded_md()
                            .px(px(10.))
                            .py(px(5.))
                            .text_size(px(12.))
                            .text_color(rgb(TEXT))
                            .child(status),
                    );
                }
                let (icon, label, tone) = if self.in_eagle(&current.slide) {
                    (Icon::Saved, "Saved to Eagle", Tone::Confirmed)
                } else if matches!(current.slide.source, Source::Demo(_)) {
                    (Icon::Save, "Demo", Tone::Off)
                } else if self.saving {
                    (Icon::Waiting, "Saving…", Tone::Off)
                } else {
                    (
                        Icon::Save,
                        "Save to Eagle",
                        if self.can_save() {
                            Tone::Primary
                        } else {
                            Tone::Off
                        },
                    )
                };
                let can_open =
                    current.slide.pin.is_some() && !matches!(current.slide.source, Source::Demo(_));
                let can_move = !self.browsing && self.pending != Some(Pending::SignIn);
                let can_step = can_move && self.can_advance();
                let can_back = can_move && self.next_index(-1).is_some();
                let can_change = self.can_change_seed();
                let can_avoid = self.can_avoid();
                let undo = self.undo_until.is_some();
                let nav = |active| if active { Tone::Plain } else { Tone::Off };
                let bar = rail()
                    .id("controls")
                    .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
                    .on_hover(cx.listener(|s, inside: &bool, _, cx| {
                        if s.over_controls != *inside {
                            s.over_controls = *inside;
                            s.hold();
                            cx.notify();
                        }
                    }))
                    .child(
                        icon_button(
                            "avoid",
                            Icon::Avoid,
                            "Avoid this direction (A)",
                            nav(can_avoid),
                        )
                        .when(can_avoid, |d| {
                            d.on_click(cx.listener(|s, _, _, cx| s.avoid_current(cx)))
                        }),
                    )
                    .child(
                        icon_button(
                            "open-pin",
                            Icon::External,
                            if can_open {
                                "Open in Pinterest (P)"
                            } else {
                                "No source pin"
                            },
                            nav(can_open),
                        )
                        .when(can_open, |d| {
                            d.on_click(cx.listener(|s, _, _, cx| s.open_pin(cx)))
                        }),
                    )
                    .child(
                        icon_button("previous", Icon::Back, "Previous (←)", nav(can_back))
                            .when(can_back, |d| {
                                d.on_click(cx.listener(|s, _, _, cx| s.step(-1, cx)))
                            }),
                    )
                    .child(
                        controls::eagle_button(icon, label, tone)
                            .when(tone == Tone::Primary, |d| {
                                d.on_click(cx.listener(|s, _, _, cx| s.save(cx)))
                            }),
                    )
                    .child(
                        icon_button("next", Icon::Next, "Next (→)", nav(can_step))
                            .when(can_step, |d| {
                                d.on_click(cx.listener(|s, _, _, cx| s.step(1, cx)))
                            }),
                    )
                    .child(
                        icon_button(
                            "change-seed",
                            Icon::Shuffle,
                            "Shuffle Eagle seeds (E)",
                            nav(can_change),
                        )
                        .when(can_change, |d| {
                            d.on_click(cx.listener(|s, _, _, cx| s.change_seed(cx)))
                        }),
                    )
                    .child(
                        icon_button("undo-avoid", Icon::Undo, "Undo Avoid (U)", nav(undo))
                            .when(undo, |d| {
                                d.on_click(cx.listener(|s, _, _, cx| s.undo_avoid(cx)))
                            }),
                    );
                window = window.child(
                    div()
                        .absolute()
                        .bottom(px(16.))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(bar),
                );
            }
        } else {
            let text = self
                .error
                .as_deref()
                .unwrap_or(if self.browsing || self.loading {
                    "Finding images…"
                } else {
                    "Preparing images…"
                })
                .to_owned();
            window = window.child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(15.))
                    .child(
                        div()
                            .text_base()
                            .max_w(px(440.))
                            .text_color(rgb(MUTED))
                            .child(text),
                    )
                    .when(self.error.is_some(), |d| {
                        d.child(
                            div().grid().grid_cols(3).gap(px(8.)).children([
                                button("Reconnect Eagle", true, false)
                                    .on_click(cx.listener(|s, _, _, cx| s.connect(cx))),
                                button("Open images", true, false)
                                    .on_click(cx.listener(|s, _, _, cx| s.choose(cx))),
                                button("Play demo", true, false)
                                    .on_click(cx.listener(|s, _, _, cx| s.demo(cx))),
                            ]),
                        )
                    }),
            );
        }
        if self.inside && !self.panel {
            let full = w.is_fullscreen();
            window = window.child(
                rail()
                    .absolute()
                    .top(px(12.))
                    .left(px(12.))
                    .child(
                        icon_button("settings", Icon::Settings, "Settings (F2)", Tone::Chrome)
                            .on_click(cx.listener(|s, _, _, cx| s.toggle_panel(cx))),
                    )
                    .child(
                        icon_button(
                            "fullscreen",
                            if full { Icon::Collapse } else { Icon::Expand },
                            if full {
                                "Exit fullscreen (F11)"
                            } else {
                                "Fullscreen (F11)"
                            },
                            Tone::Chrome,
                        )
                        .on_click(|_, w, _| w.toggle_fullscreen()),
                    ),
            );
        }
        if self.panel {
            window = window.child(self.settings_panel(w, cx));
        }
        if (self.inside || self.panel) && !w.is_fullscreen() {
            window = window.child(caption_controls(w.is_maximized(), self.hwnd));
        }
        if let Some((message, _)) = &self.toast {
            window = window.child(
                div()
                    .absolute()
                    .top(px(20.))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .bg(rgb(PANEL))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .rounded_md()
                            .px(px(14.))
                            .py(px(8.))
                            .text_sm()
                            .max_w(px(480.))
                            .child(message.clone()),
                    ),
            );
        }
        window
    }
}

fn demo_slide(id: u8, group: Option<u8>) -> Slide {
    let pin = |id| format!("https://www.pinterest.com/pin/{id}/");
    Slide {
        name: format!("Local demonstration {id}"),
        pin: Some(pin(id)),
        related_to: group.map(pin),
        source: Source::Demo(id),
    }
}
fn decode(slide: Slide, eagle: &Eagle, skip_small: bool) -> Result<Displayed, String> {
    let mut eagle_path = None;
    let image = match &slide.source {
        Source::Eagle(id) => {
            let path = eagle.image_path(id)?;
            eagle_path = Some(path.clone());
            decode_local(path)?
        }
        Source::Local(path) => decode_local(path.clone())?,
        Source::Demo(i) => demo_image(*i),
    };
    let (width, height) = (image.width(), image.height());
    if skip_small
        && (matches!(slide.source, Source::Eagle(_))
            || matches!(slide.source, Source::Local(_)) && slide.pin.is_some())
        && !pinterest_digger::gallery::usable_seed_resolution(width, height)
    {
        return Err("No images meet the minimum size.".into());
    }
    let mut rgba = if width.max(height) > 2560 {
        image.thumbnail(2560, 2560).into_rgba8()
    } else {
        image.into_rgba8()
    };
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Displayed {
        original: (width, height),
        eagle_path,
        slide,
        image: Arc::new(RenderImage::new([image::Frame::new(rgba)])),
    })
}
fn decode_local(path: PathBuf) -> Result<DynamicImage, String> {
    if !std::fs::metadata(&path).is_ok_and(|s| s.is_file() && s.len() <= 40_000_000) {
        return Err("Image missing or file too large.".into());
    }
    let error = |_| "Could not read the image.".to_owned();
    let mut reader = ImageReader::open(path)
        .map_err(error)?
        .with_guessed_format()
        .map_err(error)?;
    if !matches!(
        reader.format(),
        Some(
            image::ImageFormat::Png
                | image::ImageFormat::Jpeg
                | image::ImageFormat::WebP
                | image::ImageFormat::Gif
                | image::ImageFormat::Bmp
        )
    ) {
        return Err("Unsupported image format.".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(160_000_000);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|_| "Cannot open image. It may be too large.".into())
}
fn demo_image(id: u8) -> DynamicImage {
    let (w, h) = if id.is_multiple_of(3) {
        (560, 780)
    } else {
        (1040, 650)
    };
    let palettes = [
        [192., 122., 78.],
        [93., 158., 139.],
        [110., 128., 176.],
        [175., 98., 117.],
        [151., 167., 92.],
        [166., 124., 183.],
    ];
    let p = palettes[(usize::from(id) - 1) % palettes.len()];
    DynamicImage::ImageRgba8(RgbaImage::from_fn(w, h, |x, y| {
        let u = x as f32 / w as f32;
        let v = y as f32 / h as f32;
        let drift = f32::from(id) * 0.81;
        let mut tone = 0.96 - v * 0.65;
        if (u - 0.71).powi(2) + ((v - 0.30) * h as f32 / w as f32).powi(2) < 0.011 {
            tone = 1.29;
        }
        for layer in 0..5 {
            let m = layer as f32;
            let edge = 0.44
                + m * 0.115
                + 0.074 * (u * (6.0 + m) + drift + 1.9 * m).sin()
                + 0.025 * (u * 17.0 + m).cos();
            if v > edge {
                tone = 0.54 - m * 0.075 + (v - edge) * 0.19;
            }
        }
        let n = ((x.wrapping_mul(727).wrapping_add(y.wrapping_mul(1087))).rotate_left((x + y) % 15)
            % 17) as f32
            - 8.;
        let [r, g, b] = p.map(|c| (c * tone + 11. + n * 0.32).clamp(0., 255.) as u8);
        Rgba([r, g, b, 255])
    }))
}

fn main() {
    if update::helper() {
        return;
    }
    let launch = Launch::parse(std::env::args_os().skip(1));
    gpui_platform::application().run(move |cx| {
        cx.set_quit_mode(QuitMode::LastWindowClosed);
        let bounds = Bounds::centered(None, size(px(960.), px(540.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(490.), px(430.))),
                titlebar: Some(TitlebarOptions {
                    title: Some(TITLE.into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |w, cx| cx.new(|cx| Viewer::new(launch, w, cx)),
        )
        .detach();
        cx.activate(true);
    });
}
