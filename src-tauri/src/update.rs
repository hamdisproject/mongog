//! Looks for a newer release, downloads it once the user agrees and installs it
//! once they restart. Windows sends the user to the website instead.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine};
use semver::Version;
use serde_json::{Value, json};
use sha2::{Digest, Sha512};

use crate::error::{AppError, Category, Result};
use crate::settings::normalize_settings;
use crate::storage::Database;
use crate::supervisor::Emit;
use crate::util::new_id;

mod installer;

pub const STATUS_EVENT: &str = "mongog:event:update-status";
pub const DEFAULT_FEED: &str = "https://mongog.com/update";
const RELEASES_URL: &str = "https://mongog.com/releases";
const DEVICE_ID_HEADER: &str = "X-MongoG-Device-Id";
const DEVICE_ID_SETTING: &str = "updates:device-id";
/// The Windows installer leaves this file when the user refuses the id there.
const REFUSED_IN_INSTALLER: &str = "no-installation-id";
const TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);
const DELIVERY: &str = if cfg!(windows) { "website" } else { "in-app" };
const MANIFEST: &str = if cfg!(target_os = "macos") {
    "latest-mac.yml"
} else if cfg!(windows) {
    "latest.yml"
} else {
    "latest-linux.yml"
};

pub struct Updates {
    /// `None` in builds that do not look for updates.
    source: Option<Source>,
    current: String,
    emit: Emit,
    /// Closes the app and starts it again.
    restart: Box<dyn Fn() + Send + Sync>,
    state: Mutex<State>,
    /// Only one check runs at a time; others wait and get its result.
    checking: tokio::sync::Mutex<()>,
}

struct State {
    status: Value,
    release: Option<Release>,
}

pub enum Source {
    Feed(Feed),
    /// Isolated end-to-end tests pretend that this version is available.
    Fixed(String),
}

pub type DeviceId = Arc<dyn Fn() -> Option<String> + Send + Sync>;

#[derive(Clone)]
pub struct Feed {
    pub url: String,
    /// Asked before each request, because the user can turn the id off.
    pub device_id: DeviceId,
    /// The folder for downloads.
    pub cache: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
struct Release {
    version: String,
    package: Package,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Package {
    /// The address below the feed, such as `files/2.0.0/macos/arm64/a.zip`.
    path: String,
    sha512: String,
    size: u64,
}

/// One pseudonymous id per installation. Without a stored one no id is sent, or
/// every start would look like a new device. Turning the id off forgets it.
pub fn device_id(db: &Database) -> Option<String> {
    if normalize_settings(&db.app_settings())["updates"]["sendInstallationId"] == false {
        let _ = db.set_setting(DEVICE_ID_SETTING, "");
        return None;
    }
    let valid = |id: &String| uuid::Uuid::parse_str(id).is_ok_and(|id| id.get_version_num() == 4);
    if let Some(id) = db.setting(DEVICE_ID_SETTING).ok()?.filter(valid) {
        return Some(id);
    }
    let id = new_id();
    db.set_setting(DEVICE_ID_SETTING, &id).ok()?;
    Some(id)
}

/// Turns the id off if the user refused it in the installer.
pub fn apply_installer_choice(db: &Database, directory: &Path) -> Result<()> {
    let refused = directory.join(REFUSED_IN_INSTALLER);
    if refused.exists() {
        let mut settings = normalize_settings(&db.app_settings());
        settings["updates"]["sendInstallationId"] = false.into();
        db.set_setting("app", &settings.to_string())?;
        // The user may turn the id on later, so the answer counts only once.
        let _ = std::fs::remove_file(refused);
    }
    Ok(())
}

impl Updates {
    pub fn new(source: Option<Source>, current: &str, emit: Emit, restart: Box<dyn Fn() + Send + Sync>) -> Arc<Self> {
        let state = Mutex::new(State { status: json!({ "phase": "idle" }), release: None });
        Arc::new(Self {
            source,
            current: current.into(),
            emit,
            restart,
            state,
            checking: tokio::sync::Mutex::default(),
        })
    }

    fn publish(&self, mut status: Value) {
        status["delivery"] = DELIVERY.into();
        self.state.lock().unwrap().status = status.clone();
        (self.emit)(STATUS_EVENT, status);
    }

    fn fail(&self, error: AppError) {
        self.publish(json!({ "phase": "error", "error": error.redacted().message }));
    }

    /// Whether a download runs or waits for the restart.
    fn is_installing(&self) -> bool {
        matches!(self.state.lock().unwrap().status["phase"].as_str(), Some("downloading" | "downloaded"))
    }

    pub async fn check(&self) -> Value {
        if let Some(source) = self.source.as_ref().filter(|_| !self.is_installing()) {
            if let Ok(_checking) = self.checking.try_lock() {
                self.publish(json!({ "phase": "checking" }));
                match self.newer_release(source).await {
                    Ok(Some(release)) => {
                        let status = json!({ "phase": "available", "version": release.version });
                        self.state.lock().unwrap().release = Some(release);
                        self.publish(status);
                    }
                    Ok(None) => self.publish(json!({ "phase": "up-to-date" })),
                    Err(error) => self.fail(error),
                }
            } else {
                drop(self.checking.lock().await);
            }
        }
        let mut status = match &self.source {
            Some(_) => self.state.lock().unwrap().status.clone(),
            None => {
                let delivery = if crate::store::data_directory().is_some() { "store" } else { DELIVERY };
                json!({ "phase": "not-supported", "delivery": delivery })
            }
        };
        status["currentVersion"] = self.current.as_str().into();
        status
    }

    async fn newer_release(&self, source: &Source) -> Result<Option<Release>> {
        let release = match source {
            Source::Fixed(version) => Release { version: version.clone(), package: Package::default() },
            Source::Feed(feed) => {
                let feed = feed.clone();
                blocking(move || latest_release(&feed)).await?
            }
        };
        let parse = |text: &str| Version::parse(text).map_err(|_| failed(format!("{text} is not a version")));
        Ok((parse(&release.version)? > parse(&self.current)?).then_some(release))
    }

    /// Downloads the available release, or installs the downloaded one.
    pub async fn install(self: &Arc<Self>) -> Result<()> {
        if DELIVERY == "website" {
            let message = format!("Download the latest MongoG release from {RELEASES_URL}.");
            return Err(AppError::new(Category::Unknown, message));
        }
        let (downloaded, release) = {
            let mut state = self.state.lock().unwrap();
            let downloaded = state.status["phase"] == "downloaded";
            let Some(release) = state.release.clone().filter(|_| downloaded || state.status["phase"] == "available")
            else {
                let message = "An update must be available before it can be downloaded.";
                return Err(AppError::new(Category::Unknown, message));
            };
            // A second request must not start the same step again.
            state.status["phase"] = "downloading".into();
            (downloaded, release)
        };
        let updates = self.clone();
        let done =
            blocking(move || if downloaded { updates.install_package(&release) } else { updates.download(&release) });
        if let Err(error) = done.await {
            self.fail(error);
        }
        Ok(())
    }

    fn download(&self, release: &Release) -> Result<()> {
        let publish = |phase: &str, progress: Option<u64>| {
            let mut status = json!({ "phase": phase, "version": release.version });
            if let Some(progress) = progress {
                status["progress"] = progress.into();
            }
            self.publish(status);
        };
        publish("downloading", None);
        if let Some(Source::Feed(feed)) = &self.source {
            download(feed, &release.package, &|percent| publish("downloading", Some(percent)))?;
        }
        publish("downloaded", None);
        Ok(())
    }

    fn install_package(&self, release: &Release) -> Result<()> {
        if let Some(Source::Feed(feed)) = &self.source {
            let path = feed.package_path(&release.package);
            // It lay on the disk since the download.
            let content = std::fs::read(&path).map_err(failed)?;
            release.package.verify(Sha512::new_with_prefix(content))?;
            installer::install(&path)?;
        }
        (self.restart)();
        Ok(())
    }

    pub fn dismiss(&self) {
        if !self.is_installing() {
            self.publish(json!({ "phase": "idle" }));
        }
    }
}

impl Feed {
    fn get(&self, name: &str, timeout: Duration) -> Result<ureq::Body> {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(timeout)).build().into();
        let mut request = agent.get(format!("{}/{name}", self.url.trim_end_matches('/')));
        if let Some(id) = (self.device_id)() {
            request = request.header(DEVICE_ID_HEADER, id);
        }
        Ok(request.call().map_err(failed)?.into_body())
    }

    fn package_path(&self, package: &Package) -> PathBuf {
        self.cache.join("mongog-updater/pending").join(package.name())
    }
}

impl Package {
    fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or_default()
    }

    fn verify(&self, hash: Sha512) -> Result<()> {
        let matches = BASE64_STANDARD.encode(hash.finalize()) == self.sha512;
        if matches { Ok(()) } else { Err(failed("sha512 checksum mismatch")) }
    }
}

fn failed(error: impl std::fmt::Display) -> AppError {
    AppError::new(Category::Unknown, format!("The update failed: {error}"))
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(failed)?
}

fn latest_release(feed: &Feed) -> Result<Release> {
    let manifest = feed.get(MANIFEST, TIMEOUT)?.read_to_string().map_err(failed)?;
    parse_manifest(&manifest, std::env::consts::ARCH)
}

/// Reads the lines that `scripts/generate-update-manifests.mjs` or the website
/// writes. The website does not indent the list and puts packages into folders.
fn parse_manifest(manifest: &str, arch: &str) -> Result<Release> {
    let mut version = None;
    let mut packages = Vec::<Package>::new();
    for line in manifest.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim().trim_matches(['\'', '"']);
        let nested = key.starts_with(' ');
        match (key.trim_start(), packages.last_mut()) {
            ("version", _) if !nested => version = Some(value.to_owned()),
            ("- url", _) => packages.push(Package { path: value.into(), ..Package::default() }),
            // The same keys without indentation repeat the first package.
            ("sha512", Some(package)) if nested => package.sha512 = value.into(),
            ("size", Some(package)) if nested => package.size = value.parse().map_err(failed)?,
            _ => {}
        }
    }
    let version = version.ok_or_else(|| failed("the server returned no version"))?;
    // macOS has a package for each architecture; the others have a single one.
    let suffix = if arch == "aarch64" { "-arm64.zip" } else { "-x64.zip" };
    let single = packages.len() == 1;
    let package = packages.into_iter().find(|package| single || package.name().ends_with(suffix));
    let package = package.ok_or_else(|| failed("there is no package for this computer"))?;
    // Every part becomes part of an address, and the last one of a local path.
    let safe = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    if package.path.split('/').any(|part| part.is_empty() || part.starts_with('.') || !part.chars().all(safe)) {
        return Err(failed("the package has an invalid name"));
    }
    Ok(Release { version, package })
}

/// Saves the package under its name only if it is the announced one.
fn download(feed: &Feed, package: &Package, progress: &dyn Fn(u64)) -> Result<()> {
    let path = feed.package_path(package);
    let folder = path.parent().expect("packages have a folder");
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(failed(error)),
        _ => std::fs::create_dir_all(folder).map_err(failed)?,
    }
    let part = path.with_added_extension("part");
    let saved = save(feed, package, &part, progress).and_then(|()| std::fs::rename(&part, &path).map_err(failed));
    if saved.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    saved
}

fn save(feed: &Feed, package: &Package, path: &Path, progress: &dyn Fn(u64)) -> Result<()> {
    let mut body = feed.get(&package.path, DOWNLOAD_TIMEOUT)?.into_reader().take(package.size + 1);
    let mut file = std::fs::File::create(path).map_err(failed)?;
    let mut hash = Sha512::new();
    let mut buffer = vec![0; 256 * 1024];
    let (mut read, mut shown) = (0, 0);
    loop {
        let length = body.read(&mut buffer).map_err(failed)?;
        if length == 0 {
            break;
        }
        file.write_all(&buffer[..length]).map_err(failed)?;
        hash.update(&buffer[..length]);
        read += length as u64;
        let percent = read * 100 / package.size.max(1);
        if percent > shown {
            shown = percent;
            progress(percent.min(100));
        }
    }
    file.sync_all().map_err(failed)?;
    package.verify(hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers one request after the other with the given responses.
    fn serve(answers: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/update/", server.local_addr().unwrap());
        let answer = move |answer: String| {
            let (mut stream, _) = server.accept().unwrap();
            let mut request = [0; 2048];
            let length = stream.read(&mut request).unwrap();
            stream.write_all(answer.as_bytes()).unwrap();
            String::from_utf8_lossy(&request[..length]).to_lowercase()
        };
        (url, std::thread::spawn(move || answers.into_iter().map(answer).collect()))
    }

    fn ok(body: &str) -> String {
        format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len())
    }

    fn manifest(version: &str, content: &str) -> String {
        let hash = BASE64_STANDARD.encode(Sha512::digest(content));
        format!(
            "version: \"{version}\"\nfiles:\n  - url: \"a.rpm\"\n    sha512: \"{hash}\"\n    size: {}\n",
            content.len()
        )
    }

    fn updates(url: String, cache: &Path) -> (Arc<Updates>, Arc<Mutex<Vec<Value>>>) {
        let feed = Feed { url, device_id: Arc::new(|| Some("the-id".into())), cache: cache.into() };
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let emit: Emit = Arc::new(move |_, status| seen.lock().unwrap().push(status["phase"].clone()));
        (Updates::new(Some(Source::Feed(feed)), "1.2.28", emit, Box::new(|| ())), events)
    }

    #[tokio::test]
    async fn newer_releases_are_reported() {
        let missing = "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".into();
        let (url, requests) = serve(vec![ok(&manifest("1.10.0", "")), ok(&manifest("1.2.28", "")), missing]);
        let (updates, _) = updates(url, Path::new("unused"));
        let expected =
            json!({ "phase": "available", "version": "1.10.0", "delivery": DELIVERY, "currentVersion": "1.2.28" });
        assert_eq!(updates.check().await, expected);
        assert_eq!(updates.check().await["phase"], "up-to-date");
        assert_eq!(updates.check().await["phase"], "error");
        let requests = requests.join().unwrap();
        assert!(requests[0].starts_with(&format!("get /update/{MANIFEST} ")), "{requests:?}");
        assert!(requests[0].contains("x-mongog-device-id: the-id"), "{requests:?}");
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn only_the_announced_package_is_kept() {
        let cache = tempfile::tempdir().unwrap();
        let manifest = manifest("2.0.0", "package");
        let (url, requests) = serve(vec![ok(&manifest), ok("another"), ok(&manifest), ok("package")]);
        let (updates, events) = updates(url, cache.path());
        let path = cache.path().join("mongog-updater/pending/a.rpm");
        assert!(updates.install().await.is_err(), "nothing is available yet");

        updates.check().await;
        updates.install().await.unwrap();
        let status = updates.state.lock().unwrap().status.clone();
        assert!(status["error"].as_str().unwrap().contains("checksum mismatch"), "{status}");
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 0);

        updates.check().await;
        updates.install().await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"package");
        assert_eq!(updates.check().await["phase"], "downloaded", "a check keeps the download");
        assert!(requests.join().unwrap()[3].contains("x-mongog-device-id: the-id"));

        std::fs::write(&path, "changed").unwrap();
        updates.install().await.unwrap();
        let status = updates.state.lock().unwrap().status.clone();
        assert!(status["error"].as_str().unwrap().contains("checksum mismatch"), "{status}");
        let events = events.lock().unwrap();
        assert!(events.ends_with(&["downloading".into(), "downloading".into(), "downloaded".into(), "error".into()]));
    }

    #[test]
    fn the_installation_id_can_be_turned_off() {
        let directory = tempfile::tempdir().unwrap();
        let db = Database::open(&directory.path().join("mongog.db")).unwrap();
        let first = device_id(&db).unwrap();
        apply_installer_choice(&db, directory.path()).unwrap();
        assert_eq!(device_id(&db), Some(first.clone()), "nobody refused");

        let refused = directory.path().join(REFUSED_IN_INSTALLER);
        std::fs::write(&refused, "").unwrap();
        db.set_setting("app", r#"{"theme":"light"}"#).unwrap();
        apply_installer_choice(&db, directory.path()).unwrap();
        assert!(!refused.exists());
        assert_eq!(device_id(&db), None);
        assert_eq!(db.app_settings()["theme"], "light");

        db.set_setting("app", r#"{"updates":{"sendInstallationId":true}}"#).unwrap();
        apply_installer_choice(&db, directory.path()).unwrap();
        assert_ne!(device_id(&db).unwrap(), first, "the old id is forgotten");
    }

    #[tokio::test]
    async fn checks_without_an_id_send_no_header() {
        let (url, requests) = serve(vec![ok(&manifest("2.0.0", ""))]);
        let feed = Feed { url, device_id: Arc::new(|| None), cache: "unused".into() };
        let updates = Updates::new(Some(Source::Feed(feed)), "1.0.0", Arc::new(|_, _| ()), Box::new(|| ()));
        assert_eq!(updates.check().await["phase"], "available");
        assert!(!requests.join().unwrap()[0].contains("device-id"));
    }

    #[test]
    fn manifests_name_the_package_of_this_computer() {
        let package = |name: &str| format!("  - url: \"{name}\"\n    sha512: \"{name}-hash\"\n    size: 7\n");
        let mac = format!(
            "version: \"2.0.0\"\nfiles:\n{}{}path: \"x\"\nsha512: \"first\"\n",
            package("MongoG-2.0.0-macOS-arm64.zip"),
            package("MongoG-2.0.0-macOS-x64.zip"),
        );
        let release = parse_manifest(&mac, "x86_64").unwrap();
        let name = "MongoG-2.0.0-macOS-x64.zip";
        assert_eq!(release.package, Package { path: name.into(), sha512: format!("{name}-hash"), size: 7 });
        assert!(parse_manifest(&mac, "aarch64").unwrap().package.name().ends_with("-arm64.zip"));
        for name in ["../a", "https://x/a", "..", "", "/a", "a//b", "a/../b", "a/", "-\\b"] {
            assert!(parse_manifest(&format!("version: 2.0.0\nfiles:\n{}", package(name)), "x86_64").is_err(), "{name}");
        }
    }

    #[test]
    fn manifests_of_the_website_are_read() {
        let manifest = "version: 1.5.0\nfiles:\n\
            - url: files/1.5.0/macos/arm64/MongoG-1.5.0-macOS-arm64.zip\n  sha512: arm==\n  size: 7\n\
            - url: files/1.5.0/macos/x64/MongoG-1.5.0-macOS-x64.zip\n  sha512: x64==\n  size: 8\n\
            path: files/1.5.0/macos/arm64/MongoG-1.5.0-macOS-arm64.zip\nsha512: arm==\n\
            releaseDate: 2026-12-29T22:30:25.4692840Z\n";
        let path = "files/1.5.0/macos/x64/MongoG-1.5.0-macOS-x64.zip";
        let expected = Package { path: path.into(), sha512: "x64==".into(), size: 8 };
        assert_eq!(parse_manifest(manifest, "x86_64").unwrap(), Release { version: "1.5.0".into(), package: expected });
        let package = parse_manifest(manifest, "aarch64").unwrap().package;
        assert_eq!((package.name(), package.sha512.as_str()), ("MongoG-1.5.0-macOS-arm64.zip", "arm=="));
        let feed = Feed { url: "u".into(), device_id: Arc::new(|| None), cache: "cache".into() };
        let expected = Path::new("cache/mongog-updater/pending/MongoG-1.5.0-macOS-arm64.zip");
        assert_eq!(feed.package_path(&package), expected);
    }
}
