//! Anonymous stable releases. No browser session or Eagle credentials cross this boundary.
use crate::retention::directory;
use reqwest::{blocking::Client, redirect::Policy};
use ring::{digest, signature};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{self, Command},
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime},
};

const REPO: &str = "shimodatami/pinterestDigger";
const EXE: &str = "pinterestDigger.exe";
const LIMIT: u64 = 160 * 1024 * 1024;
const PUBLIC: &[u8; 32] = include_bytes!("../assets/update-ed25519.pub");
#[cfg(not(pd_qa))]
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
#[cfg(pd_qa)]
pub const CURRENT: &str = "1.1.0";
const VERIFY: &str = "Could not verify the update.";
const NETWORK: &str = "Cannot reach GitHub.";
const IO: &str = "Check free space and folder permissions.";
const BAD: &str = "Could not read release information.";
type Result<T> = std::result::Result<T, &'static str>;
fn version(raw: &str) -> Option<[u32; 3]> {
    let mut parts = raw.split('.');
    let mut nums = [0; 3];
    for value in &mut nums {
        let s = parts.next()?;
        *value = s.parse().ok()?;
        if value.to_string() != s {
            return None;
        }
    }
    parts.next().is_none().then_some(nums)
}
fn newer(raw: &str) -> bool {
    version(raw) > version(CURRENT)
}
fn hash(bytes: &[u8]) -> String {
    digest::digest(&digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect()
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    repository: String,
    tag: String,
    version: String,
    target: String,
    file: String,
    size: u64,
    sha256: String,
}
fn verify(raw: &[u8], sig: &[u8], expected: &str, public: &[u8]) -> Result<Manifest> {
    signature::UnparsedPublicKey::new(&signature::ED25519, public)
        .verify(raw, sig)
        .map_err(|_| VERIFY)?;
    let m: Manifest = serde_json::from_slice(raw).map_err(|_| VERIFY)?;
    if m.repository != REPO
        || m.version != expected
        || !newer(&m.version)
        || m.tag != format!("v{expected}")
        || m.file != EXE
        || m.target != "windows-x86_64"
        || !cfg!(all(windows, target_arch = "x86_64"))
        || !(1..=LIMIT).contains(&m.size)
        || m.sha256.len() != 64
        || !m.sha256.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err(VERIFY);
    }
    Ok(m)
}
fn check_binary(bytes: &[u8], m: &Manifest) -> Result<()> {
    if bytes.len() as u64 != m.size || !bytes.starts_with(b"MZ") || hash(bytes) != m.sha256 {
        return Err(VERIFY);
    }
    Ok(())
}
fn trusted(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "api.github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}
struct GitHub {
    client: Client,
    api: String,
    web: String,
}
impl GitHub {
    fn new() -> Result<Self> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(180))
            .user_agent(concat!("pinterestDigger/", env!("CARGO_PKG_VERSION")))
            .redirect(Policy::custom(|a| {
                if a.previous().len() < 4 && trusted(a.url()) {
                    a.follow()
                } else {
                    a.stop()
                }
            }))
            .build()
            .map_err(|_| NETWORK)?;
        #[cfg(pd_qa)]
        {
            let port = std::env::var("PD_TEST_PORT")
                .map_err(|_| BAD)?
                .parse::<u16>()
                .map_err(|_| BAD)?;
            let api = format!("http://127.0.0.1:{port}");
            Ok(Self {
                client,
                web: api.clone(),
                api,
            })
        }
        #[cfg(not(pd_qa))]
        Ok(Self {
            client,
            api: "https://api.github.com".into(),
            web: "https://github.com".into(),
        })
    }
    fn get(&self, url: String, limit: u64) -> Result<Vec<u8>> {
        let r = self
            .client
            .get(url)
            .timeout(Duration::from_secs(if limit <= 1048576 { 20 } else { 180 }))
            .send()
            .map_err(|_| NETWORK)?;
        match r.status().as_u16() {
            200 => {}
            404 => return Err("Release or download not found."),
            403 | 429 => return Err("GitHub rate limit reached. Try again later."),
            _ => return Err(NETWORK),
        }
        if r.content_length().is_some_and(|n| n > limit) {
            return Err(VERIFY);
        }
        let mut bytes = Vec::new();
        r.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| NETWORK)?;
        if bytes.len() as u64 > limit {
            return Err(VERIFY);
        }
        Ok(bytes)
    }
    fn latest(&self) -> Result<String> {
        #[derive(Deserialize)]
        struct Release {
            tag_name: String,
            draft: bool,
            prerelease: bool,
        }
        let data = self.get(
            format!("{}/repos/{REPO}/releases/latest", self.api),
            1048576,
        )?;
        let release: Release = serde_json::from_slice(&data).map_err(|_| BAD)?;
        let v = release.tag_name.strip_prefix('v').ok_or(BAD)?;
        if release.draft || release.prerelease || version(v).is_none() {
            return Err(BAD);
        }
        Ok(v.into())
    }
    fn prepare(&self, wanted: &str) -> Result<Prepared> {
        if !newer(wanted) || self.latest()? != wanted {
            return Err("The release changed. Check again.");
        }
        let base = format!("{}/{REPO}/releases/download/v{wanted}", self.web);
        let raw = self.get(format!("{base}/update.json"), 4096)?;
        let sig = self.get(format!("{base}/update.sig"), 64)?;
        let m = verify(&raw, &sig, wanted, PUBLIC)?;
        let exe = self.get(format!("{base}/{EXE}"), m.size)?;
        check_binary(&exe, &m)?;
        let parent = current()?.parent().ok_or(IO)?.to_owned();
        let dir = parent.join(format!(".pd-update-{:032x}", rand::random::<u128>()));
        fs::create_dir(&dir).map_err(|_| IO)?;
        let stage = Prepared {
            dir,
            version: wanted.into(),
        };
        for (name, data) in [
            (EXE, exe.as_slice()),
            ("update.json", &raw),
            ("update.sig", &sig),
        ] {
            write(&stage.dir.join(name), data)?;
        }
        stage.check()?;
        Ok(stage)
    }
}
fn write(p: &Path, data: &[u8]) -> Result<()> {
    let mut out = File::create_new(p).map_err(|_| IO)?;
    out.write_all(data)
        .and_then(|_| out.sync_all())
        .map_err(|_| IO)
}
fn read(p: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta = p.symlink_metadata().map_err(|_| IO)?;
    if !crate::retention::plain(&meta) || !meta.is_file() || meta.len() > limit {
        return Err(VERIFY);
    }
    let mut bytes = Vec::new();
    File::open(p)
        .map_err(|_| IO)?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| IO)?;
    if bytes.len() as u64 != meta.len() {
        return Err(VERIFY);
    }
    Ok(bytes)
}
fn current() -> Result<PathBuf> {
    std::env::current_exe().map_err(|_| IO)
}
#[derive(Clone)]
pub struct Prepared {
    dir: PathBuf,
    version: String,
}
impl Prepared {
    fn check(&self) -> Result<Manifest> {
        if !directory(&self.dir) {
            return Err(IO);
        }
        let raw = read(&self.dir.join("update.json"), 4096)?;
        let sig = read(&self.dir.join("update.sig"), 64)?;
        let m = verify(&raw, &sig, &self.version, PUBLIC)?;
        check_binary(&read(&self.dir.join(EXE), m.size)?, &m)?;
        Ok(m)
    }
}

// A copy of the installed build waits for its verified parent. Never accept a
// target path, executable arguments or a download URL from command line input.
const HELPER: &str = "apply.exe";
const OLD: &str = "previous.exe";
const FAILED: &str = "Could not restart. Current version kept.";
fn stage_name(name: &str) -> bool {
    name.strip_prefix(".pd-update-")
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}
fn creation(h: windows_sys::Win32::Foundation::HANDLE) -> Result<u64> {
    use windows_sys::Win32::{Foundation::FILETIME, System::Threading::GetProcessTimes};
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: caller holds the process handle; all four outputs are valid.
    if unsafe { GetProcessTimes(h, &mut start, &mut end, &mut kernel, &mut user) } == 0 {
        return Err(FAILED);
    }
    Ok(((start.dwHighDateTime as u64) << 32) | start.dwLowDateTime as u64)
}
fn start_helper(stage: &Prepared) -> Result<()> {
    stage.check()?;
    let exe = current()?;
    let dir = &stage.dir;
    if exe.file_name().and_then(|n| n.to_str()) != Some(EXE) {
        return Err("Rename the file to pinterestDigger.exe and retry.");
    }
    let helper = dir.join(HELPER);
    let old = read(&exe, LIMIT)?;
    if !helper.exists() {
        write(&helper, &old)?;
    }
    if read(&helper, LIMIT)? != old {
        return Err(VERIFY);
    }
    let start = creation(unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() })?;
    let mut child = Command::new(helper)
        .arg("--pd-apply")
        .arg(process::id().to_string())
        .arg(start.to_string())
        .arg(&stage.version)
        .spawn()
        .map_err(|_| FAILED)?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && child.try_wait().map_err(|_| FAILED)?.is_none() {
        if read(&dir.join("ready"), 16).is_ok_and(|v| v == child.id().to_string().as_bytes()) {
            write(&dir.join("go"), b"ok")?;
            return Ok(());
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(FAILED)
}
// Windows may hold an image open briefly after the process handle signals.
// Retry sharing failures only while both files still match this transaction.
fn replace(src: &Path, dst: &Path, from: &str, to: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if hash(&read(dst, LIMIT)?) != from || hash(&read(src, LIMIT)?) != to {
            return Err(VERIFY);
        }
        match fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(e)
                if matches!(e.raw_os_error(), Some(5 | 32 | 33 | 1224))
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(150));
            }
            Err(_) => return Err(FAILED),
        }
    }
}
fn apply(pid: u32, started: u64, wanted: String) -> Result<()> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::*,
    };
    let me = current()?;
    let dir = me.parent().ok_or(FAILED)?;
    if me.file_name() != Some(HELPER.as_ref())
        || !dir
            .file_name()
            .and_then(|f| f.to_str())
            .is_some_and(stage_name)
    {
        return Err(FAILED);
    }
    let stage = Prepared {
        dir: dir.to_owned(),
        version: wanted,
    };
    stage.check()?;
    let exe = dir.parent().ok_or(FAILED)?.join(EXE);
    // SAFETY: the real handle is retained from identity check through wait, then closed once.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | 0x00100000, 0, pid) };
    if handle.is_null() {
        return Err(FAILED);
    }
    let wait = (|| {
        let mut buf = vec![0u16; 32768];
        let mut n = buf.len() as u32;
        if creation(handle)? != started
            || unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut n) } == 0
        {
            return Err(FAILED);
        }
        let parent = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n as usize]));
        if parent != exe || read(&exe, LIMIT)? != read(&me, LIMIT)? {
            return Err(FAILED);
        }
        write(&dir.join("ready"), process::id().to_string().as_bytes())?;
        if unsafe { WaitForSingleObject(handle, 45000) } != WAIT_OBJECT_0
            || read(&dir.join("go"), 2)? != b"ok"
        {
            return Err(FAILED);
        }
        Ok(())
    })();
    unsafe { CloseHandle(handle) };
    wait?;
    let original = hash(&read(&me, LIMIT)?);
    if hash(&read(&exe, LIMIT)?) != original {
        return Err(FAILED);
    }
    let mut launch = Command::new(&exe);
    #[cfg(pd_qa)]
    launch.args(["--offline", "--demo"]);
    let backup = dir.join(OLD);
    let mut installed = None;
    let result = (|| {
        let manifest = stage.check()?;
        // Keep an independent backup; Windows rename replaces the destination atomically.
        write(&backup, &read(&me, LIMIT)?)?;
        if read(&backup, LIMIT)? != read(&me, LIMIT)? {
            return Err(FAILED);
        }
        replace(&dir.join(EXE), &exe, &original, &manifest.sha256)?;
        installed = Some(manifest.sha256.clone());
        if check_binary(&read(&exe, LIMIT)?, &manifest).is_err() {
            return Err(VERIFY);
        }
        let mut child = launch
            .env("PD_HEALTH_STAGE", dir.file_name().unwrap())
            .spawn()
            .map_err(|_| FAILED)?;
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            if child.try_wait().map_err(|_| FAILED)?.is_some() {
                return Err(FAILED);
            }
            if read(&dir.join("health"), 80)
                .is_ok_and(|v| v == format!("{}:{}", child.id(), stage.version).as_bytes())
            {
                thread::sleep(Duration::from_millis(800));
                if child.try_wait().map_err(|_| FAILED)?.is_some() {
                    return Err(FAILED);
                }
                let _ = fs::remove_file(&backup);
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(FAILED);
            }
            thread::sleep(Duration::from_millis(100));
        }
    })();
    if result.is_err() {
        // Do not kill or overwrite a running/unrelated process to recover a timeout.
        if let Some(updated) = installed {
            replace(&backup, &exe, &updated, &original)?;
        }
        if hash(&read(&exe, LIMIT)?) != original {
            return Err(VERIFY);
        }
        launch
            .env_remove("PD_HEALTH_STAGE")
            .env("PD_ROLLBACK", "1")
            .spawn()
            .map_err(|_| FAILED)?;
    }
    result
}
pub fn helper() -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some("--pd-apply".as_ref()) {
        return false;
    }
    let mut next = || args.next().and_then(|v| v.into_string().ok());
    if let (Some(pid), Some(start), Some(ver)) = (
        next().and_then(|s| s.parse().ok()),
        next().and_then(|s| s.parse().ok()),
        next(),
    ) {
        let _ = apply(pid, start, ver);
    }
    true
}
// Called only after GPUI has opened a window and executed its first timer callback.
pub fn healthy() {
    if let Ok(name) = std::env::var("PD_HEALTH_STAGE")
        && stage_name(&name)
        && let Ok(exe) = current()
        && let Some(parent) = exe.parent()
    {
        let dir = parent.join(name);
        if directory(&dir)
            && write(
                &dir.join("health"),
                format!("{}:{CURRENT}", process::id()).as_bytes(),
            )
            .is_ok()
        {
            thread::spawn(move || {
                // A surviving previous.exe is recovery evidence. Leave it alone.
                for _ in 0..40 {
                    thread::sleep(Duration::from_millis(250));
                    if dir.join(OLD).exists() {
                        continue;
                    }
                    if fs::remove_file(dir.join(HELPER)).is_ok() {
                        for file in ["update.json", "update.sig", "health", "ready", "go"] {
                            let _ = fs::remove_file(dir.join(file));
                        }
                        let _ = fs::remove_dir(dir);
                        break;
                    }
                }
            });
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
struct Hint {
    repo: String,
    checked: u64,
    latest: Option<String>,
}
fn clock() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn save_hint(path: &Path, h: &Hint) -> Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", rand::random::<u64>()));
    if !path.parent().is_some_and(directory) {
        return Err(IO);
    }
    write(&tmp, &serde_json::to_vec(h).map_err(|_| IO)?)?;
    fs::rename(tmp, path).map_err(|_| IO)
}
enum Reply {
    Checked(String),
    Prepared(Prepared),
    Restart,
}
pub struct Updater {
    path: Option<PathBuf>,
    hint: Hint,
    auto: bool,
    next: Instant,
    pub open: bool,
    pub ready: Option<Prepared>,
    receiver: Option<mpsc::Receiver<Result<Reply>>>,
    pub message: String,
    pub restarting: bool,
    pub health_sent: bool,
}
impl Updater {
    pub fn new(automatic: bool) -> Self {
        let path = crate::browser::data_dir().map(|p| p.join("github-update.json"));
        let mut hint = path
            .as_ref()
            .and_then(|p| read(p, 1024).ok())
            .and_then(|b| serde_json::from_slice::<Hint>(&b).ok())
            .filter(|h| h.repo == REPO && h.checked <= clock())
            .unwrap_or_default();
        hint.latest = hint.latest.filter(|v| newer(v));
        let message = if std::env::var_os("PD_ROLLBACK").is_some() {
            "Update failed. Previous version restored.".into()
        } else if let Some(v) = &hint.latest {
            format!("Update available · v{v}")
        } else {
            "Check GitHub for a stable release.".into()
        };
        Self {
            path,
            hint,
            auto: automatic,
            next: Instant::now() + Duration::from_secs(12),
            open: false,
            ready: None,
            receiver: None,
            message,
            restarting: false,
            health_sent: false,
        }
    }
    pub fn busy(&self) -> bool {
        self.receiver.is_some() || self.restarting
    }
    pub fn available(&self) -> bool {
        self.hint.latest.is_some()
    }
    pub fn check(&mut self, manual: bool) {
        if self.busy() || self.ready.is_some() {
            return;
        }
        let now = clock();
        self.next = Instant::now() + Duration::from_secs(60);
        if !manual && now.saturating_sub(self.hint.checked) < 86400 {
            return;
        }
        self.hint.checked = now;
        self.hint.repo = REPO.into();
        let saved = self
            .path
            .as_ref()
            .is_some_and(|p| save_hint(p, &self.hint).is_ok());
        if !manual && !saved {
            return;
        }
        self.job("Checking GitHub…", || {
            GitHub::new()?.latest().map(Reply::Checked)
        });
    }
    pub fn download(&mut self) {
        if self.busy() || self.ready.is_some() {
            return;
        }
        if let Some(v) = self.hint.latest.clone() {
            self.job("Downloading and verifying…", move || {
                GitHub::new()?.prepare(&v).map(Reply::Prepared)
            });
        }
    }
    pub fn restart(&mut self) {
        if !self.busy()
            && let Some(stage) = self.ready.clone()
        {
            self.restarting = true;
            self.job("Preparing to restart…", move || {
                start_helper(&stage)?;
                Ok(Reply::Restart)
            });
        }
    }
    fn job(&mut self, msg: &str, work: impl FnOnce() -> Result<Reply> + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.receiver = Some(rx);
        self.message = msg.into();
        thread::spawn(move || {
            let _ = tx.send(work());
        });
    }
    pub fn poll(&mut self, cx: &mut gpui::Context<crate::Viewer>) {
        if !self.health_sent {
            self.health_sent = true;
            healthy();
        }
        if self.auto && Instant::now() >= self.next && !self.busy() && self.ready.is_none() {
            self.check(false);
            cx.notify();
        }
        let Some(rx) = &self.receiver else { return };
        let reply = match rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Err(FAILED),
        };
        self.receiver = None;
        match reply {
            Err(e) => {
                if self.restarting {
                    self.ready = None;
                }
                self.restarting = false;
                self.message = e.into();
            }
            Ok(Reply::Checked(v)) => {
                self.message = if newer(&v) {
                    format!("Update available · v{v}")
                } else {
                    "You’re up to date.".into()
                };
                self.hint.latest = newer(&v).then_some(v);
                if let Some(p) = &self.path {
                    let _ = save_hint(p, &self.hint);
                }
            }
            Ok(Reply::Prepared(stage)) => {
                self.message = format!("v{} verified · Restart to apply", stage.version);
                self.ready = Some(stage);
            }
            Ok(Reply::Restart) => {
                cx.quit();
            }
        }
        cx.notify();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numeric_stable_releases_only() {
        assert!(version("1.10.0") > version("1.9.9"));
        for bad in [
            "01.2.3",
            "+1.0.0",
            "1.0",
            "1.2.3-rc",
            "v1.2.3",
            "1.2.3/other",
            "1.2.3.4",
        ] {
            assert!(version(bad).is_none())
        }
    }

    #[test]
    fn authenticated_update_binds_release_and_bytes() {
        use signature::{Ed25519KeyPair, KeyPair};
        let key = Ed25519KeyPair::from_seed_unchecked(&[5; 32]).unwrap();
        let public = key.public_key().as_ref();
        let mut m = serde_json::json!({"repository":REPO,"tag":"v2.0.0","version":"2.0.0","target":"windows-x86_64","file":EXE,"size":4,"sha256":hash(b"MZ00")});
        let raw = m.to_string();
        let sig = key.sign(raw.as_bytes());
        let manifest = verify(raw.as_bytes(), sig.as_ref(), "2.0.0", public).unwrap();
        assert!(check_binary(b"MZ00", &manifest).is_ok());
        assert!(check_binary(b"MZ01", &manifest).is_err());
        assert!(verify(raw.as_bytes(), sig.as_ref(), "2.0.0", PUBLIC).is_err());
        assert!(verify(raw.as_bytes(), &[], "2.0.0", public).is_err());
        assert!(verify(raw.as_bytes(), sig.as_ref(), "2.0.1", public).is_err());
        for field in ["target", "file", "repository", "tag"] {
            let mut bad = m.clone();
            bad[field] = "wrong".into();
            let raw = bad.to_string();
            assert!(
                verify(
                    raw.as_bytes(),
                    key.sign(raw.as_bytes()).as_ref(),
                    "2.0.0",
                    public
                )
                .is_err()
            );
        }
        m["version"] = "0.1.0".into();
        m["tag"] = "v0.1.0".into();
        let raw = m.to_string();
        assert!(
            verify(
                raw.as_bytes(),
                key.sign(raw.as_bytes()).as_ref(),
                "0.1.0",
                public
            )
            .is_err()
        );
        for u in [
            "http://github.com/",
            "https://github.com.evil.invalid/",
            "https://name@github.com/",
            "https://github.com:8443/",
        ] {
            assert!(!trusted(&url::Url::parse(u).unwrap()));
        }
        assert!(trusted(
            &url::Url::parse("https://release-assets.githubusercontent.com/test").unwrap()
        ));
    }
}
