//! One STA owns both the hidden reader and the visible, user-operated sign-in pane.
//! HTTPS image bytes come from the actual WebView2 responses, not a second client.
use crate::access::AccessStop;
use crate::gallery::{
    Slide, Source, pin_path_id, pin_url, pinterest_origin, usable_seed_resolution,
};
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use url::Url;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CoTaskMemPWSTR, CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    WebResourceResponseReceivedEventHandler, WebResourceResponseViewGetContentCompletedHandler,
};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, IStream,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface, PCWSTR, PWSTR};

/// One related pin extracted from a rendered pin page (matches browser_dom.js).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelatedItem {
    pub pin: String,
    pub image: String,
    pub name: String,
}

/// Result of crawling a single seed pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrawlOutcome {
    Related(Vec<RelatedItem>),
    Login,
    Empty,
}

/// Shape returned by `src/browser_dom.js`.
#[derive(Debug, Deserialize)]
struct DomPayload {
    #[serde(default)]
    seed: Option<String>,
    #[serde(default)]
    login: bool,
    #[serde(default)]
    rows: Vec<RelatedItem>,
    #[serde(default)]
    sources: Vec<String>,
}

// ---------------------------------------------------------------------------
// Pure logic (unit tested without WebView2).
// ---------------------------------------------------------------------------

/// Parse the JSON produced by `browser_dom.js` into a [`CrawlOutcome`].
fn parse_page(json: &str) -> Result<(String, CrawlOutcome, Vec<String>), AccessStop> {
    let payload: DomPayload = serde_json::from_str(json).map_err(|_| AccessStop::OtherFailure)?;
    let seed = payload.seed.ok_or(AccessStop::OtherFailure)?;
    if payload.login {
        return Ok((seed, CrawlOutcome::Login, Vec::new()));
    }
    if payload.rows.is_empty() {
        return Ok((seed, CrawlOutcome::Empty, payload.sources));
    }
    Ok((seed, CrawlOutcome::Related(payload.rows), payload.sources))
}
#[cfg(test)]
fn parse_dom_payload(json: &str) -> Result<CrawlOutcome, AccessStop> {
    parse_page(json).map(|(_, outcome, _)| outcome)
}

/// Map a crawl result onto the gallery pipeline, returning slides whose source
/// is a deterministic local cache path (the image bytes are fetched lazily).
///
/// `seed` is the normalized pin URL of the seed this batch belongs to; it is
/// stored as `related_to` so the explorer can keep digging from the same root.
pub fn related_slides(cache_dir: &Path, seed: &str, items: &[RelatedItem]) -> Vec<Slide> {
    items
        .iter()
        .filter_map(|item| {
            let pin = pin_url(&item.pin)?;
            let path = cache_path_for_image(cache_dir, &item.pin, &item.image);
            let name = if item.name.trim().is_empty() {
                "Related pin".to_string()
            } else {
                item.name.trim().to_string()
            };
            Some(Slide {
                name,
                pin: Some(pin),
                related_to: Some(seed.to_string()),
                source: Source::Local(path),
            })
        })
        .collect()
}

/// Deterministic local cache path for a related image, keyed by its pin URL.
pub fn cache_path_for(cache_dir: &Path, pin: &str) -> PathBuf {
    let hash = fnv1a_64(pin);
    let ext = image_ext(pin);
    cache_dir.join(format!("{:016x}.{}", hash, ext))
}

/// Cache path for a related image: the file name is keyed by the pin URL
/// (stable identity, dedup-friendly) but the extension follows the image URL
/// so the cached bytes carry their real format.
pub fn cache_path_for_image(cache_dir: &Path, pin: &str, image: &str) -> PathBuf {
    let hash = fnv1a_64(pin);
    let ext = image_ext(image);
    cache_dir.join(format!("{:016x}.{}", hash, ext))
}

/// Drop slides whose pin URL was already seen (by this seed batch or the pool).
pub fn dedup_slides(slides: Vec<Slide>, seen: &HashSet<String>) -> Vec<Slide> {
    slides
        .into_iter()
        .filter(|slide| {
            slide
                .pin
                .as_ref()
                .map(|pin| !seen.contains(pin))
                .unwrap_or(true)
        })
        .collect()
}

fn image_ext(url: &str) -> &'static str {
    let lower = url.to_ascii_lowercase();
    let path = lower.split(['?', '#']).next().unwrap_or("");
    if path.ends_with(".png") {
        "png"
    } else if path.ends_with(".webp") {
        "webp"
    } else if path.ends_with(".gif") {
        "gif"
    } else if path.ends_with(".bmp") {
        "bmp"
    } else {
        "jpg"
    }
}

/// Stable 64-bit FNV-1a hash (no external crate, deterministic across runs).
fn fnv1a_64(s: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in s.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

// Keep WebView2, settings, cache and viewing history together. Never copy a
// browser profile or combine it with an earlier prototype's data. Once an
// official profile is in use, a later trial launch cannot supersede it.
fn profile_dir(local: &Path) -> PathBuf {
    let official = local.join("pinterestDigger");
    let previous = local.join("pinterestDigger-isolated");
    let has_player_data =
        |path: &Path| path.join("view-history.jsonl").is_file() || path.join("cache-hd").is_dir();
    if !has_player_data(&official) && has_player_data(&previous) {
        previous
    } else {
        official
    }
}

pub fn data_dir() -> Option<PathBuf> {
    static PROFILE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    PROFILE
        .get_or_init(|| std::env::var_os("LOCALAPPDATA").map(|p| profile_dir(Path::new(&p))))
        .clone()
}

// Only this explicit entry point can accept a home page. A redirected pin
// must still pass the normal origin and pin identity checks.
pub const HOME: &str = "https://www.pinterest.com/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    Pinterest,
    Fixture(u16),
}
impl Site {
    fn page(self, seed: &str) -> Option<String> {
        if seed == HOME {
            return Some(match self {
                Site::Pinterest => HOME.into(),
                Site::Fixture(port) => format!("http://127.0.0.1:{port}/"),
            });
        }
        let pin = pin_url(seed)?;
        Some(match self {
            Site::Pinterest => pin,
            Site::Fixture(port) => {
                format!("http://127.0.0.1:{port}{}", Url::parse(&pin).ok()?.path())
            }
        })
    }
    fn verify(self, actual: &str, seed: &str) -> Result<(), AccessStop> {
        let url = Url::parse(actual).map_err(|_| AccessStop::UnknownOrigin)?;
        let trusted = match self {
            Site::Pinterest => url.scheme() == "https" && pinterest_origin(&url),
            Site::Fixture(p) => {
                url.origin().ascii_serialization() == format!("http://127.0.0.1:{p}")
            }
        };
        if !trusted {
            return Err(AccessStop::UnknownOrigin);
        }
        if seed == HOME {
            return (url.path() == "/").then_some(()).ok_or(AccessStop::NonPin);
        }
        if url.path() == "/" {
            return Err(AccessStop::Home);
        }
        let actual_id = pin_path_id(&url).ok_or(AccessStop::NonPin)?;
        let requested = Url::parse(seed).map_err(|_| AccessStop::NonPin)?;
        if Some(actual_id) != pin_path_id(&requested) {
            return Err(AccessStop::PinChanged);
        }
        Ok(())
    }
    fn login(self) -> String {
        match self {
            Site::Pinterest => "https://www.pinterest.com/login/".into(),
            Site::Fixture(p) => format!("http://127.0.0.1:{p}/login/"),
        }
    }
    fn image(self, s: &str) -> bool {
        let Ok(url) = Url::parse(s) else { return false };
        if !url.username().is_empty() || url.password().is_some() {
            return false;
        }
        match self {
            Site::Pinterest => {
                url.scheme() == "https"
                    && url.port().is_none()
                    && url.host_str() == Some("i.pinimg.com")
            }
            Site::Fixture(p) => {
                url.scheme() == "http"
                    && url.host_str() == Some("127.0.0.1")
                    && url.port() == Some(p)
                    && url.path().starts_with("/img/")
            }
        }
    }
}

// Depth-first traversal: keep siblings from prior pages, newest branch first.
// Store links, not image data. Every candidate retains its actual parent.
#[derive(Default)]
struct Trail {
    head: String,
    origin: Option<String>,
    pending: VecDeque<(String, RelatedItem)>,
    skipped: HashSet<String>,
}
impl Trail {
    // A small image isn't a slide, but its page can lead to a usable one.
    // Keep these links behind real siblings without moving the playback head.
    fn skip_small(&mut self, parent: String, rows: Vec<RelatedItem>, seen: &HashSet<String>) {
        self.skipped.insert(parent.clone());
        for mut row in rows {
            if self.pending.len() >= 64 {
                break;
            }
            let Some(pin) = pin_url(&row.pin) else {
                continue;
            };
            if seen.contains(&pin)
                || self.skipped.contains(&pin)
                || self.pending.iter().any(|(_, old)| old.pin == pin)
            {
                continue;
            }
            row.pin = pin;
            self.pending.push_back((parent.clone(), row));
        }
    }

    fn extend(&mut self, parent: &str, rows: Vec<RelatedItem>, seen: &HashSet<String>) {
        self.head = parent.to_owned();
        self.pending
            .retain(|(_, row)| row.pin != parent && !seen.contains(&row.pin));
        for mut row in rows.into_iter().rev() {
            let Some(pin) = pin_url(&row.pin) else {
                continue;
            };
            if pin == parent || seen.contains(&pin) || self.skipped.contains(&pin) {
                continue;
            }
            self.pending.retain(|(_, old)| old.pin != pin);
            row.pin = pin;
            self.pending.push_front((parent.to_owned(), row));
        }
        // Four complete DOM result pages at most, regardless of session duration.
        self.pending.truncate(64);
    }
}

pub enum Action {
    Read {
        seed: String,
        skip_small: bool,
        seen: HashSet<String>,
    },
    Login,
}
pub struct Job {
    pub id: u64,
    pub generation: u64,
    pub action: Action,
}
pub struct Reply {
    pub id: u64,
    pub candidates: usize,
    pub result: Result<Slide, AccessStop>,
}
pub struct BrowserHandle {
    pub send: Sender<Job>,
    pub receive: Receiver<Reply>,
}

pub fn spawn_browser(site: Site) -> Option<BrowserHandle> {
    let dir = data_dir()?;
    let (send, rx) = mpsc::channel::<Job>();
    let (tx, receive) = mpsc::channel();
    std::thread::Builder::new()
        .name("Pinterest STA".into())
        .spawn(move || {
            if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_err() {
                return;
            }
            {
                let mut host = None;
                let mut blocked = None;
                let mut trail = Trail::default();
                let mut parked = VecDeque::<Trail>::new();
                let mut generation = None;
                loop {
                    if !pump_messages() {
                        break;
                    }
                    let job = match rx.recv_timeout(Duration::from_millis(40)) {
                        Ok(j) => j,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => break,
                    };
                    if generation != Some(job.generation) {
                        parked.clear();
                        trail = Trail::default();
                        generation = Some(job.generation);
                    }
                    let result = (|| {
                        if let Some(stop) = blocked {
                            return Err(stop);
                        }
                        if host.is_none() {
                            host = Some(BrowserHost::new(&dir.join("browser"))?);
                        }
                        let h = host.as_ref().unwrap();
                        match job.action {
                            Action::Read {
                                seed,
                                skip_small,
                                seen,
                            } => {
                                // Keep related lists, not extra browser windows. A pin seen
                                // on another route is no longer eligible when we resume.
                                if trail.head != seed {
                                    let next = parked
                                        .iter()
                                        .position(|t| t.head == seed)
                                        .and_then(|i| parked.remove(i))
                                        .unwrap_or_default();
                                    let old = std::mem::replace(&mut trail, next);
                                    if !old.head.is_empty() && old.head != HOME {
                                        parked.push_front(old);
                                        parked.truncate(3);
                                    }
                                }
                                trail.pending.retain(|(_, row)| !seen.contains(&row.pin));
                                let mut slide = h.read(
                                    site,
                                    &seed,
                                    &dir.join("cache-hd"),
                                    skip_small,
                                    &seen,
                                    &mut trail,
                                )?;
                                // The suspended trail, not the last painted frame, owns this root.
                                // A home recommendation starts a new route of its own.
                                if trail.origin.is_none() {
                                    trail.origin = slide.pin.clone();
                                }
                                slide.related_to = trail.origin.clone();
                                if let (Source::Local(path), Some(origin)) =
                                    (&slide.source, &trail.origin)
                                    && let Some(index) = source_index(path)
                                    && let Ok(parsed) = Url::parse(origin)
                                    && let Some(id) = pin_path_id(&parsed)
                                    && let Ok(mut file) =
                                        std::fs::File::create_new(index.with_extension("root"))
                                {
                                    use std::io::Write;
                                    let _ = file.write_all(id.as_bytes());
                                }
                                Ok(slide)
                            }
                            Action::Login => h.login(site),
                        }
                    })();
                    if let Err(stop @ (AccessStop::Forbidden | AccessStop::RateLimited { .. })) =
                        &result
                    {
                        blocked = Some(*stop);
                    }
                    if matches!(result, Err(AccessStop::RuntimeUnavailable)) {
                        host = None;
                    }
                    if tx
                        .send(Reply {
                            id: job.id,
                            candidates: trail.pending.len(),
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }
            unsafe { CoUninitialize() };
        })
        .ok()?;
    Some(BrowserHandle { send, receive })
}

struct HostWindow(HWND);
impl Drop for HostWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}
struct BrowserHost {
    webview: ICoreWebView2,
    controller: ICoreWebView2Controller,
    window: HostWindow,
}
impl Drop for BrowserHost {
    fn drop(&mut self) {
        unsafe {
            let _ = self.controller.Close();
        }
    }
}

// All callbacks run on the same apartment. Never block on a receiver here.
fn await_value<T>(slot: &RefCell<Option<T>>, secs: u64) -> Option<T> {
    wait_until(Duration::from_secs(secs), || slot.borrow().is_some())
        .then(|| slot.borrow_mut().take())
        .flatten()
}
impl BrowserHost {
    fn new(udf: &Path) -> Result<Self, AccessStop> {
        use AccessStop::RuntimeUnavailable as unavailable;
        std::fs::create_dir_all(udf).map_err(|_| unavailable)?;
        unsafe {
            let instance = HINSTANCE::from(GetModuleHandleW(None).map_err(|_| unavailable)?);
            let class = windows::core::w!("PinterestDiggerBrowser");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: instance,
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let window = HostWindow(
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    windows::core::w!(
                        "Pinterest — After signing in, close this window and press R to resume"
                    ),
                    WS_OVERLAPPEDWINDOW,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    960,
                    700,
                    None,
                    None,
                    Some(instance),
                    None,
                )
                .map_err(|_| unavailable)?,
            );
            let udf_wide = to_wide(&udf.to_string_lossy());
            let options: ICoreWebView2EnvironmentOptions =
                CoreWebView2EnvironmentOptions::default().into();
            let env_slot = Rc::new(RefCell::new(None));
            let slot = env_slot.clone();
            let env_handler =
                CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env| {
                    *slot.borrow_mut() = Some(hr.ok().and(env));
                    Ok(())
                }));
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR::from_raw(udf_wide.as_ptr()),
                &options,
                &env_handler,
            )
            .map_err(|_| unavailable)?;
            let env = await_value(&env_slot, 25).flatten().ok_or(unavailable)?;
            let ctrl_slot = Rc::new(RefCell::new(None));
            let slot = ctrl_slot.clone();
            let handler =
                CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, ctrl| {
                    *slot.borrow_mut() = Some(hr.ok().and(ctrl));
                    Ok(())
                }));
            env.CreateCoreWebView2Controller(window.0, &handler)
                .map_err(|_| unavailable)?;
            let controller = await_value(&ctrl_slot, 25).flatten().ok_or(unavailable)?;
            let webview = controller.CoreWebView2().map_err(|_| unavailable)?;
            controller
                .SetBounds(RECT {
                    left: 0,
                    top: 0,
                    right: 1100,
                    bottom: 800,
                })
                .map_err(|_| unavailable)?;
            controller.SetIsVisible(false).map_err(|_| unavailable)?;
            Ok(Self {
                webview,
                controller,
                window,
            })
        }
    }
    fn login(&self, site: Site) -> Result<Slide, AccessStop> {
        let url = to_wide(&site.login());
        unsafe {
            self.webview
                .Navigate(PCWSTR::from_raw(url.as_ptr()))
                .map_err(|_| AccessStop::Network)?;
            self.controller
                .SetIsVisible(true)
                .map_err(|_| AccessStop::RuntimeUnavailable)?;
            let hwnd = self.window.0;
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(hwnd);
            let mut previous = RECT::default();
            while pump_messages() && IsWindowVisible(hwnd).as_bool() {
                let mut bounds = RECT::default();
                if GetClientRect(hwnd, &mut bounds).is_ok() && bounds != previous {
                    let _ = self.controller.SetBounds(bounds);
                    previous = bounds;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            let _ = self.controller.SetIsVisible(false);
            let _ = self.webview.Stop();
        }
        // Closing the pane does not prove login succeeded. Wait for explicit resume.
        Err(AccessStop::NeedsUser)
    }

    // Resolve one image per job. A dead end consumes an older, unvisited branch.
    fn read(
        &self,
        site: Site,
        seed: &str,
        cache: &Path,
        skip_small: bool,
        seen: &HashSet<String>,
        trail: &mut Trail,
    ) -> Result<Slide, AccessStop> {
        if trail.head != seed {
            *trail = Trail::default();
            trail.origin = pin_url(seed);
            let mut rows = self.page(site, seed, None)?.0;
            if seed == HOME {
                rows.shuffle(&mut rand::rng());
            }
            trail.extend(seed, rows, seen);
        }
        let mut failure = AccessStop::NoRelated;
        // Give remaining siblings a second batch without an immediate burst.
        for attempt in 0..6 {
            let Some((parent, item)) = trail.pending.front().cloned() else {
                break;
            };
            if attempt == 3 {
                wait_until(Duration::from_secs(3), || false);
            }
            let pin = item.pin.clone();
            match self.page(site, &pin, Some((cache, &parent, item, skip_small))) {
                Ok((links, Some(slide))) => {
                    trail.pending.pop_front();
                    trail.extend(&pin, links, seen);
                    return Ok(slide);
                }
                Ok((links, None)) => {
                    trail.pending.pop_front();
                    trail.skip_small(pin, links, seen);
                    failure = AccessStop::TooSmall;
                    continue;
                }
                Err(
                    e @ (AccessStop::ImageUnavailable
                    | AccessStop::PinChanged
                    | AccessStop::Http(404 | 410)),
                ) => failure = e,
                // Preserve the failed item for explicit resume; never branch after a refusal.
                Err(e) => return Err(e),
            }
            trail.pending.pop_front();
        }
        if trail.pending.is_empty() {
            trail.head.clear();
        }
        Err(failure)
    }

    fn page(
        &self,
        site: Site,
        seed: &str,
        detail: Option<(&Path, &str, RelatedItem, bool)>,
    ) -> Result<(Vec<RelatedItem>, Option<Slide>), AccessStop> {
        let want_image = detail.is_some();
        let url = site.page(seed).ok_or(AccessStop::OtherFailure)?;
        let wv = self
            .webview
            .cast::<ICoreWebView2_2>()
            .map_err(|_| AccessStop::RuntimeUnavailable)?;
        // WebView2 requires GetContent during the response event. Keep bounded stream
        // handles only until DOM matching; never read headers or unselected bodies.
        let images = Rc::new(RefCell::new(HashMap::new()));
        let slot = images.clone();
        // Reserve one slot for the exact high-resolution variant chosen after layout.
        let requested = Rc::new(RefCell::new(None::<String>));
        let selected = requested.clone();
        // A refused image may never have a naturalWidth, so DOM matching alone
        // cannot detect an access stop. Check responses before stream admission.
        let denial = Rc::new(Cell::new(None));
        let denied = denial.clone();
        let response = WebResourceResponseReceivedEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                unsafe {
                    let mut uri = PWSTR::null();
                    args.Request()?.Uri(&mut uri)?;
                    let uri = CoTaskMemPWSTR::from(uri).to_string();
                    if site.image(&uri) {
                        let res = args.Response()?;
                        let mut status = 0;
                        res.StatusCode(&mut status)?;
                        if matches!(status, 401 | 403 | 429) {
                            denied.set(Some(AccessStop::response(status as u16, false, None)));
                            return Ok(());
                        }
                        if !want_image
                            || (slot.borrow().len() >= 47
                                && !slot.borrow().contains_key(&uri)
                                && selected.borrow().as_ref() != Some(&uri))
                        {
                            return Ok(());
                        }
                        let result = Rc::new(RefCell::new(None));
                        slot.borrow_mut().insert(uri, (status, result.clone()));
                        if status == 200 {
                            let out = result.clone();
                            let handler = WebResourceResponseViewGetContentCompletedHandler::create(
                                Box::new(move |hr, stream: Option<IStream>| {
                                    *out.borrow_mut() = Some(hr.ok().and(stream));
                                    Ok(())
                                }),
                            );
                            if res.GetContent(&handler).is_err() {
                                *result.borrow_mut() = Some(None);
                            }
                        }
                    }
                }
            }
            Ok(())
        }));
        let mut token = 0;
        unsafe { wv.add_WebResourceResponseReceived(&response, &mut token) }
            .map_err(|_| AccessStop::RuntimeUnavailable)?;
        let result = (|| {
            // Keep the parent HWND hidden while the controller lays out deferred cards.
            unsafe { self.controller.SetIsVisible(true) }
                .map_err(|_| AccessStop::RuntimeUnavailable)?;
            if let Err(reason) = self.navigate(&url) {
                if !transient_navigation(reason) {
                    return Err(reason);
                }
                // Retry this exact document once, not a different branch. Keep pumping
                // browser events so a late image denial can still cancel the retry.
                wait_until(Duration::from_secs(3), || denial.get().is_some());
                if let Some(stop) = denial.get() {
                    return Err(stop);
                }
                images.borrow_mut().clear();
                self.navigate(&url)?;
            }
            let start = Instant::now();
            loop {
                let (actual, outcome, sources) =
                    parse_page(&self.script(include_str!("browser_dom.js"))?)?;
                if let Some(stop) = denial.get() {
                    return Err(stop);
                }
                let rows = match outcome {
                    CrawlOutcome::Login => return Err(AccessStop::NeedsUser),
                    CrawlOutcome::Empty => Vec::new(),
                    CrawlOutcome::Related(rows) => rows,
                };
                let elapsed = start.elapsed();
                if let Err(stop) = site.verify(&actual, seed) {
                    if elapsed < Duration::from_secs(2)
                        && matches!(stop, AccessStop::Home | AccessStop::NonPin)
                    {
                        wait_until(Duration::from_millis(250), || false);
                        continue;
                    }
                    return Err(stop);
                }
                if let Some((cache, parent, item, skip_small)) = &detail {
                    if let Some(src) = sources.into_iter().find(|s| site.image(s)) {
                        let response = images.borrow().get(&src).cloned();
                        if let Some((status, res)) = response {
                            if matches!(status, 401 | 403 | 429) {
                                return Err(AccessStop::response(status as u16, false, None));
                            }
                            if status != 200 {
                                return Err(AccessStop::Http(status as u16));
                            }
                            // Let dynamically rendered related links arrive before leaving the page.
                            if !rows.is_empty() || elapsed >= Duration::from_secs(3) {
                                let stream = await_value(&res, 4)
                                    .flatten()
                                    .ok_or(AccessStop::ImageUnavailable)?;
                                if let Some(stop) = denial.get() {
                                    return Err(stop);
                                }
                                let mut item = item.clone();
                                item.image = src;
                                return match save_response(cache, parent, item, stream, *skip_small)
                                {
                                    Ok(slide) => Ok((rows, Some(slide))),
                                    Err(AccessStop::TooSmall) => Ok((rows, None)),
                                    Err(stop) => Err(stop),
                                };
                            }
                        } else if requested.borrow().is_none()
                            && elapsed >= Duration::from_millis(250)
                        {
                            // A higher srcset variant may not be selected at this viewport. Request
                            // exactly that public image once through WebView2, not a separate client.
                            let literal = serde_json::to_string(&src)
                                .map_err(|_| AccessStop::ImageUnavailable)?;
                            *requested.borrow_mut() = Some(src);
                            self.script(&format!(
                                "(() => {{const photo=new Image(); photo.src={literal};}})()"
                            ))?;
                        }
                    }
                } else if !rows.is_empty() {
                    return Ok((rows, None));
                }
                if elapsed >= Duration::from_secs(7) {
                    return Err(if want_image {
                        AccessStop::ImageUnavailable
                    } else {
                        AccessStop::NoRelated
                    });
                }
                wait_until(Duration::from_millis(250), || false);
            }
        })();
        unsafe {
            let _ = self.controller.SetIsVisible(false);
            let _ = wv.remove_WebResourceResponseReceived(token);
        }
        if let Some(stop) = denial.get() {
            return Err(stop);
        }
        result
    }
    fn navigate(&self, url: &str) -> Result<(), AccessStop> {
        // A page can replace its in-flight navigation. Wait for the new document,
        // not the cancellation of its predecessor. A denial is always terminal.
        let completion = Rc::new(Cell::new(None));
        let started = completion.clone();
        let expected = Rc::new(Cell::new(None));
        let id = expected.clone();
        let start = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let mut n = 0;
                unsafe { args.NavigationId(&mut n)? };
                id.set(Some(n));
                if !matches!(started.get(), Some((_, 401 | 403 | 429, _, _))) {
                    started.set(None);
                }
            }
            Ok(())
        }));
        let slot = completion.clone();
        let done = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let mut n = 0;
                let mut ok = BOOL::default();
                let mut status = 0;
                let mut error = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                unsafe {
                    args.NavigationId(&mut n)?;
                    args.IsSuccess(&mut ok)?;
                    args.WebErrorStatus(&mut error)?;
                    args.cast::<ICoreWebView2NavigationCompletedEventArgs2>()?
                        .HttpStatusCode(&mut status)?;
                }
                if matches!(status, 403 | 429)
                    || (!matches!(slot.get(), Some((_, 401 | 403 | 429, _, _)))
                        && (status == 401 || expected.get() == Some(n)))
                {
                    slot.set(Some((ok.as_bool(), status, error, Instant::now())));
                }
            }
            Ok(())
        }));
        let (mut a, mut b) = (0, 0);
        let wide = to_wide(url);
        let outcome = unsafe {
            self.webview
                .add_NavigationStarting(&start, &mut a)
                .map_err(|_| AccessStop::RuntimeUnavailable)?;
            let completed = self.webview.add_NavigationCompleted(&done, &mut b);
            let result = if completed.is_ok()
                && self
                    .webview
                    .Navigate(PCWSTR::from_raw(wide.as_ptr()))
                    .is_ok()
            {
                wait_until(Duration::from_secs(25), || {
                    completion.get().is_some_and(|(_, status, error, since)| {
                        matches!(status, 401 | 403 | 429)
                            || error != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED
                            || since.elapsed() >= Duration::from_millis(500)
                    })
                });
                completion.get()
            } else {
                None
            };
            let _ = self.webview.remove_NavigationStarting(a);
            let _ = self.webview.remove_NavigationCompleted(b);
            if result.is_none() {
                let _ = self.webview.Stop();
            }
            result
        };
        #[cfg(test)]
        eprintln!(
            "navigation (success,http,web_error)={:?}",
            outcome.map(|(ok, s, e, _)| (ok, s, e.0))
        );
        match outcome {
            Some((true, 200..=299, _, _)) => Ok(()),
            Some((_, s @ (401 | 403 | 429), _, _)) => {
                Err(AccessStop::response(s as u16, false, None))
            }
            Some((_, s @ 400..=599, _, _)) => Err(AccessStop::Http(s as u16)),
            Some((_, _, COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, _)) => {
                Err(AccessStop::PageCanceled)
            }
            None | Some((_, _, COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT, _)) => {
                Err(AccessStop::PageTimeout)
            }
            Some((_, _, error, _)) => Err(AccessStop::WebError(error.0)),
        }
    }
    fn script(&self, source: &str) -> Result<String, AccessStop> {
        let result = Rc::new(RefCell::new(None));
        let slot = result.clone();
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |hr, value| {
            *slot.borrow_mut() = Some(hr.ok().map(|_| value));
            Ok(())
        }));
        let script = to_wide(source);
        unsafe {
            self.webview
                .ExecuteScript(PCWSTR::from_raw(script.as_ptr()), &handler)
        }
        .map_err(|_| AccessStop::OtherFailure)?;
        await_value(&result, 4)
            .flatten()
            .ok_or(AccessStop::OtherFailure)
    }
}

pub fn transient_navigation(reason: AccessStop) -> bool {
    match reason {
        AccessStop::PageTimeout | AccessStop::Http(408 | 502 | 504) => true,
        AccessStop::WebError(code) => matches!(
            COREWEBVIEW2_WEB_ERROR_STATUS(code),
            COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE
                | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
                | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET
                | COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED
                | COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT
                | COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED
        ),
        _ => false,
    }
}

fn save_response(
    dir: &Path,
    seed: &str,
    item: RelatedItem,
    stream: IStream,
    skip_small: bool,
) -> Result<Slide, AccessStop> {
    let data = read_stream(stream).ok_or(AccessStop::ImageUnavailable)?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(&data))
        .with_guessed_format()
        .map_err(|_| AccessStop::ImageUnavailable)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(160_000_000);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|_| AccessStop::ImageUnavailable)?;
    if skip_small && !usable_seed_resolution(decoded.width(), decoded.height()) {
        return Err(AccessStop::TooSmall);
    }
    drop(decoded);
    std::fs::create_dir_all(dir).map_err(|_| AccessStop::OtherFailure)?;
    save_bytes(dir, seed, item, &data).ok_or(AccessStop::OtherFailure)
}
fn read_stream(stream: IStream) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 65536];
    loop {
        let mut n = 0;
        unsafe { stream.Read(chunk.as_mut_ptr().cast(), chunk.len() as u32, Some(&mut n)) }
            .ok()
            .ok()?;
        if n == 0 {
            break;
        }
        if data.len() + n as usize > 16_000_000 {
            return None;
        }
        data.extend_from_slice(&chunk[..n as usize]);
    }
    Some(data)
}
fn save_bytes(dir: &Path, seed: &str, item: RelatedItem, data: &[u8]) -> Option<Slide> {
    let ext = match image::guess_format(data).ok()? {
        image::ImageFormat::Png => "png",
        image::ImageFormat::Jpeg => "jpg",
        image::ImageFormat::WebP => "webp",
        image::ImageFormat::Gif => "gif",
        image::ImageFormat::Bmp => "bmp",
        _ => return None,
    };
    let mut slide = related_slides(dir, seed, &[item]).pop()?;
    let Source::Local(ref mut path) = slide.source else {
        return None;
    };
    path.set_extension(ext);
    // A later appearance of the pin must not overwrite a displayed or saving image.
    let key = path.file_stem()?.to_str()?.to_owned();
    let content = data.iter().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    });
    path.set_file_name(format!("{key}-{content:016x}.{ext}"));
    if !path.exists() {
        use std::io::Write;
        let mut file = std::fs::File::create_new(&*path).ok()?;
        file.write_all(data).ok()?;
    } else if std::fs::metadata(&*path).ok()?.len() != data.len() as u64
        || std::fs::read(&*path).ok()? != data
    {
        return None;
    }
    // Keep a local source ID for playback during a future slow start. Never
    // guess a source for legacy images or write browser state to this index.
    if let Some(pin) = slide.pin.as_deref().and_then(|p| Url::parse(p).ok())
        && let Some(id) = pin_path_id(&pin)
        && let Some(index) = source_index(path)
        && let Some(parent) = index.parent()
        && std::fs::create_dir_all(parent).is_ok()
        && let Ok(mut file) = std::fs::File::create_new(index)
    {
        use std::io::Write;
        let _ = file.write_all(id.as_bytes());
    }
    Some(slide)
}

fn source_index(path: &Path) -> Option<PathBuf> {
    Some(
        path.parent()?
            .parent()?
            .join("cache-sources")
            .join(path.file_name()?)
            .with_extension("pin"),
    )
}

pub fn cached_slide(path: &Path) -> Option<Slide> {
    let index = source_index(path)?;
    let pin = read_pin(&index)?;
    let (key, _) = path.file_stem()?.to_str()?.split_once('-')?;
    if key != format!("{:016x}", fnv1a_64(&pin)) {
        return None;
    }
    Some(Slide {
        name: "Pinterest".into(),
        pin: Some(pin),
        source: Source::Local(path.to_owned()),
        related_to: read_pin(&index.with_extension("root")),
    })
}
fn read_pin(index: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(&index).ok()?;
    if !meta.is_file() || !(1..=32).contains(&meta.len()) {
        return None;
    }
    let id = std::fs::read_to_string(index).ok()?;
    if !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(format!("{HOME}pin/{id}/"))
}
/// Dispatch all pending Windows messages. Returns false on WM_QUIT.
fn pump_messages() -> bool {
    let mut msg = MSG::default();
    loop {
        let ret = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) };
        if ret.0 == 0 {
            return true;
        }
        if msg.message == WM_QUIT {
            return false;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Pump messages until `cond` holds or `timeout` elapses.
fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if !pump_messages() {
            return false;
        }
        if cond() {
            return true;
        }
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// Unit tests for the pure logic.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_retry_transient_document_failures() {
        for code in [6, 9, 10, 11, 12, 13] {
            assert!(transient_navigation(AccessStop::WebError(code)));
        }
        for code in [0, 1, 2, 3, 4, 5, 8, 14, 15, 16, 17, 18] {
            assert!(!transient_navigation(AccessStop::WebError(code)));
        }
        for code in [401, 403, 429, 503] {
            assert!(!transient_navigation(AccessStop::Http(code)));
            assert!(!transient_navigation(AccessStop::response(
                code, false, None
            )));
        }
    }

    #[test]
    #[ignore = "Explicit permission required: existing WebView2 session"]
    fn session_read() {
        let mode = std::env::var("PD_SESSION_TEST").unwrap();
        assert!(matches!(mode.as_str(), "eagle" | "home"));
        assert!(std::env::var_os("PINTERESTDIGGER_WEB_FIXTURE").is_none());
        // Match the GPUI host when sharing a running WebView2 environment.
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).unwrap()
        };
        let dir = data_dir().unwrap();
        let profile = dir.join("browser");
        assert!(profile.is_dir());
        let mut pin = if mode == "home" {
            HOME.to_owned()
        } else {
            crate::eagle::Eagle::new(41595)
                .library_pins(true)
                .unwrap()
                .seeds
                .first()
                .unwrap()
                .pin
                .clone()
                .unwrap()
        };
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let host = BrowserHost::new(&profile).unwrap();
        let mut trail = Trail::default();
        let mut seen = HashSet::new();
        let count = if mode == "home" { 2 } else { 3 };
        for step in 1..=count {
            assert!(seen.insert(pin.clone()));
            let slide = host
                .read(
                    Site::Pinterest,
                    &pin,
                    &dir.join("cache-hd"),
                    true,
                    &seen,
                    &mut trail,
                )
                .unwrap();
            let Source::Local(path) = slide.source else {
                panic!()
            };
            let (w, h) = image::image_dimensions(path).unwrap();
            eprintln!(
                "step={step} direct={} size={w}x{h} pending={}",
                slide.related_to.as_ref() == Some(&pin),
                trail.pending.len()
            );
            assert!(usable_seed_resolution(w, h));
            pin = slide.pin.unwrap();
            assert!(!seen.contains(&pin));
        }
        drop(host);
        unsafe { CoUninitialize() };
    }
    #[test]
    #[ignore = "Manual public single-pin check, fresh profile, no credentials"]
    fn public_detail() {
        let root = PathBuf::from(std::env::var_os("TMPDIR").unwrap()).join(format!(
            "pd-hd-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir(&root).unwrap();
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let host = BrowserHost::new(&root.join("profile")).unwrap();
        let url = std::env::var("PD_PUBLIC_PIN").expect("set PD_PUBLIC_PIN for this opt-in test");
        let normalized = crate::gallery::pin_url(&url).expect("invalid public pin");
        let pin = normalized.as_str();
        let item = RelatedItem {
            pin: pin.into(),
            image: String::new(),
            name: String::new(),
        };
        let result = host.page(
            Site::Pinterest,
            pin,
            Some((&root.join("cache-hd"), pin, item, true)),
        );
        drop(host);
        unsafe { CoUninitialize() };
        let (_, slide) = result.unwrap();
        let Source::Local(p) = slide.unwrap().source else {
            panic!()
        };
        let (width, height) = image::image_dimensions(p).unwrap();
        eprintln!("public detail {width}x{height}");
        assert!(usable_seed_resolution(width, height));
    }
    #[test]
    fn trail_prioritizes_children_then_siblings_and_preserves_parent() {
        let pin = |n| format!("https://www.pinterest.com/pin/{n}/");
        let row = |n| RelatedItem {
            pin: pin(n),
            image: String::new(),
            name: String::new(),
        };
        let mut trail = Trail::default();
        let mut seen = HashSet::from([pin(1)]);
        trail.extend(&pin(1), vec![row(2), row(3), row(4)], &seen);
        seen.insert(pin(2));
        trail.extend(&pin(2), vec![row(1), row(5), row(3), row(5)], &seen);
        assert_eq!(
            trail.pending.into_iter().collect::<Vec<_>>(),
            vec![(pin(2), row(5)), (pin(2), row(3)), (pin(1), row(4))]
        );
    }
    #[test]
    fn home_is_an_explicit_trusted_destination_only() {
        assert_eq!(
            Site::Pinterest.verify("https://jp.pinterest.com/", HOME),
            Ok(())
        );
        assert_eq!(
            Site::Pinterest.verify("https://www.pinterest.com/pin/123/", HOME),
            Err(AccessStop::NonPin)
        );
        assert_eq!(
            Site::Pinterest.verify("https://www.pinterest.com.example.org/", HOME),
            Err(AccessStop::UnknownOrigin)
        );
        assert_eq!(
            Site::Fixture(8123).page(HOME).as_deref(),
            Some("http://127.0.0.1:8123/")
        );
        assert_eq!(
            Site::Fixture(8123).verify(HOME, HOME),
            Err(AccessStop::UnknownOrigin)
        );
    }
    #[test]
    fn detail_identity_requires_matching_pin_and_site() {
        let seed = "https://www.pinterest.com/pin/123/";
        for (actual, expected) in [
            ("https://jp.pinterest.com/pin/sky--123/", Ok(())),
            (
                "https://www.pinterest.com/pin/sky--456/",
                Err(AccessStop::PinChanged),
            ),
            ("https://www.pinterest.com/", Err(AccessStop::Home)),
            (
                "https://www.pinterest.com.evil.test/pin/123/",
                Err(AccessStop::UnknownOrigin),
            ),
        ] {
            assert_eq!(Site::Pinterest.verify(actual, seed), expected);
        }
    }
    #[test]
    fn production_never_selects_fixture_or_untrusted_images() {
        assert!(Site::Pinterest.image("https://i.pinimg.com/a.png"));
        for url in [
            "http://i.pinimg.com/a.png",
            "https://i.pinimg.com.example.org/a.png",
            "http://127.0.0.1:8123/img/a.png",
            "file:///a.png",
        ] {
            assert!(!Site::Pinterest.image(url));
        }
        assert!(Site::Fixture(8123).image("http://127.0.0.1:8123/img/a.png"));
        assert!(!Site::Fixture(8123).image("http://127.0.0.1:8124/img/a.png"));
        assert!(Site::Pinterest.page("https://example.org/pin/1/").is_none());
    }
    #[test]
    fn parses_related_rows() {
        let json = r#"{"seed":"https://www.pinterest.com/pin/123/","login":false,"rows":[{"pin":"https://www.pinterest.com/pin/456/","image":"https://i.pinimg.com/a.jpg","name":"Art"}]}"#;
        match parse_dom_payload(json).unwrap() {
            CrawlOutcome::Related(rows) => {
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].pin, "https://www.pinterest.com/pin/456/");
            }
            other => panic!("expected Related, got {other:?}"),
        }
    }

    #[test]
    fn login_page_is_detected() {
        let json = r#"{"seed":"https://www.pinterest.com/login/","login":true,"rows":[]}"#;
        assert_eq!(parse_dom_payload(json).unwrap(), CrawlOutcome::Login);
    }

    #[test]
    fn empty_rows_map_to_empty() {
        let json = r#"{"seed":"https://www.pinterest.com/pin/1/","rows":[]}"#;
        assert_eq!(parse_dom_payload(json).unwrap(), CrawlOutcome::Empty);
    }

    #[test]
    fn malformed_json_is_other_failure() {
        assert_eq!(
            parse_dom_payload("not json").unwrap_err(),
            AccessStop::OtherFailure
        );
    }

    #[test]
    fn related_slides_carry_seed_and_cache_path() {
        let dir = std::env::temp_dir().join("pd-test-cache");
        let items = vec![RelatedItem {
            pin: "https://www.pinterest.com/pin/456/".into(),
            image: "https://i.pinimg.com/a.png".into(),
            name: "  Art  ".into(),
        }];
        let slides = related_slides(&dir, "https://www.pinterest.com/pin/123/", &items);
        assert_eq!(slides.len(), 1);
        assert_eq!(
            slides[0].related_to.as_deref(),
            Some("https://www.pinterest.com/pin/123/")
        );
        assert_eq!(slides[0].name, "Art");
        match &slides[0].source {
            Source::Local(path) => {
                assert_eq!(path.parent(), Some(dir.as_path()));
                assert!(path.to_string_lossy().ends_with(".png"));
            }
            other => panic!("expected Local source, got {other:?}"),
        }
    }

    #[test]
    fn invalid_pin_urls_are_dropped() {
        let dir = std::env::temp_dir();
        let items = vec![RelatedItem {
            pin: "https://evil.example.com/pin/1/".into(),
            image: "https://i.pinimg.com/a.jpg".into(),
            name: String::new(),
        }];
        assert!(related_slides(&dir, "https://www.pinterest.com/pin/1/", &items).is_empty());
    }

    #[test]
    fn dedup_removes_seen_pins() {
        let dir = std::env::temp_dir();
        let items = vec![
            RelatedItem {
                pin: "https://www.pinterest.com/pin/2/".into(),
                image: "https://i.pinimg.com/b.jpg".into(),
                name: String::new(),
            },
            RelatedItem {
                pin: "https://www.pinterest.com/pin/3/".into(),
                image: "https://i.pinimg.com/c.jpg".into(),
                name: String::new(),
            },
        ];
        let slides = related_slides(&dir, "https://www.pinterest.com/pin/1/", &items);
        let mut seen = HashSet::new();
        seen.insert("https://www.pinterest.com/pin/2/".to_string());
        let kept = dedup_slides(slides, &seen);
        assert_eq!(kept.len(), 1);
        assert_eq!(
            kept[0].pin.as_deref(),
            Some("https://www.pinterest.com/pin/3/")
        );
    }

    #[test]
    fn cache_path_is_deterministic_and_typed() {
        let dir = Path::new("cache");
        let a = cache_path_for(dir, "https://www.pinterest.com/pin/9/");
        let b = cache_path_for(dir, "https://www.pinterest.com/pin/9/");
        assert_eq!(a, b);
        let c = cache_path_for(dir, "https://www.pinterest.com/pin/10/");
        assert_ne!(a, c);
        assert!(a.to_string_lossy().ends_with(".jpg"));
    }
}
