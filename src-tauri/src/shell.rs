//! The desktop window around the interface.
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rfd::{AsyncFileDialog, AsyncMessageDialog, MessageButtons, MessageDialogResult, MessageLevel};
use serde_json::{Value, json};
use tauri::utils::config::BundleType;
use tauri::utils::platform::bundle_type;
use tauri::webview::{Color, NewWindowResponse};
use tauri::{
    AppHandle, Context, Emitter, LogicalPosition, LogicalSize, Manager, RunEvent, State, Theme, Url, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, WindowEvent, async_runtime,
};
use tokio::sync::{Notify, oneshot};

use crate::ipc::{Config, DialogAnswer, Dialogs, Ipc, OpenDialog, SaveDialog};
use crate::settings::normalize_settings;
use crate::storage::Database;
use crate::store;
use crate::update::{self, DEFAULT_FEED, Feed, Source};
use crate::vault::{OsKeyStore, SecretVault};

const WINDOW: &str = "main";
const WINDOW_STATE: &str = "window:state";
const WINDOW_SAVE_DELAY: Duration = Duration::from_millis(500);
/// Asks the page to save its last changes; it answers with `close_window`.
const CLOSING: &str = "window:closing";
/// A page that does not start must not keep the window hidden.
const SHOW_LIMIT: Duration = Duration::from_secs(3);
const CLOSE_LIMIT: Duration = Duration::from_secs(5);

/// Whether to start again after closing.
#[derive(Default)]
struct Restart(AtomicBool);

type SetupResult<T> = Result<T, Box<dyn std::error::Error>>;

pub fn run(context: Context) {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![ipc, confirm, open_link, show_window, close_window])
        .setup(|app| setup(app.handle()))
        .build(context)
        .expect("MongoG could not start")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                let ipc = app.state::<Arc<Ipc>>().inner().clone();
                let _ = async_runtime::block_on(async { tokio::time::timeout(CLOSE_LIMIT, ipc.close()).await });
                if app.state::<Restart>().0.load(Ordering::Relaxed) {
                    tauri::process::restart(&app.env());
                }
            }
        });
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|value| value.trim().to_owned()).filter(|value| !value.is_empty())
}

fn setup(app: &AppHandle) -> SetupResult<()> {
    let test_data = variable("MONGOG_E2E_USER_DATA");
    // The folder of the Electron versions, so that everything saved there stays.
    let earlier = match &test_data {
        Some(path) => PathBuf::from(path),
        None => app.path().config_dir()?.join("MongoG"),
    };
    let store = store::data_directory().filter(|_| test_data.is_none());
    let directory = store.clone().unwrap_or_else(|| earlier.clone());
    std::fs::create_dir_all(&directory)?;
    if store.is_some() {
        store::import(&earlier.join("mongog.db"), &directory.join("mongog.db")).map_err(|error| error.message)?;
    }
    let db = Arc::new(Database::open(&directory.join("mongog.db")).map_err(|error| error.message)?);

    update::apply_installer_choice(&db, &directory).map_err(|error| error.message)?;

    // Only an isolated test run may pretend that there is an update.
    let pretended = test_data.and_then(|_| variable("MONGOG_UPDATE_E2E_VERSION")).map(Source::Fixed);
    // On Linux only the RPM package can be updated.
    let updatable =
        store.is_none() && !tauri::is_dev() && (!cfg!(target_os = "linux") || bundle_type() == Some(BundleType::Rpm));
    let feed = Feed {
        url: variable("MONGOG_UPDATE_FEED_URL").unwrap_or_else(|| DEFAULT_FEED.into()),
        device_id: {
            let db = db.clone();
            Arc::new(move || update::device_id(&db))
        },
        cache: app.path().cache_dir()?,
    };
    let update_source = pretended.or_else(|| updatable.then_some(Source::Feed(feed)));
    let updated = app.clone();
    let sender = app.clone();
    let config = Config {
        vault: SecretVault::new(db.clone(), Box::new(OsKeyStore { directory: earlier })),
        db: db.clone(),
        emit: Arc::new(move |name, payload| {
            let _ = sender.emit_to(WINDOW, name, payload);
        }),
        dialogs: Box::new(NativeDialogs(app.clone())),
        update_source,
        restart: Box::new(move || {
            updated.state::<Restart>().0.store(true, Ordering::Relaxed);
            if let Some(window) = updated.get_webview_window(WINDOW) {
                let _ = window.close();
            }
        }),
        version: app.package_info().version.to_string(),
    };
    app.manage(Restart::default());
    // The services start tasks, which needs the runtime around them.
    app.manage(Arc::new(async_runtime::block_on(async { Ipc::new(config) })));
    open_window(app, db, store)
}

fn open_window(app: &AppHandle, db: Arc<Database>, store: Option<PathBuf>) -> SetupResult<()> {
    let state: Value =
        db.setting(WINDOW_STATE).ok().flatten().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    let mut builder = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::default())
        .title("MongoG")
        .inner_size(1440.0, 900.0)
        .min_inner_size(900.0, 600.0)
        .zoom_hotkeys_enabled(true)
        .maximized(state["maximized"] == true)
        .visible(false)
        .background_color(background(&normalize_settings(&db.app_settings())["theme"], None))
        .on_navigation(is_own_page)
        .on_new_window(|url, _| {
            open_in_browser(url.as_str());
            NewWindowResponse::Deny
        });
    if let Some(store) = store {
        builder = builder.data_directory(store.join("webview"));
    }
    if let Some([x, y, width, height]) = visible_bounds(app, &state["bounds"]) {
        builder = builder.position(x, y).inner_size(width, height);
    }
    let window = builder.build()?;
    let theme = &normalize_settings(&db.app_settings())["theme"];
    let _ = window.set_background_color(Some(background(theme, window.theme().ok())));
    let hidden = window.clone();
    async_runtime::spawn(async move {
        tokio::time::sleep(SHOW_LIMIT).await;
        let _ = hidden.show();
    });
    let closing = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let window = closing.clone();
            let _ = window.emit_to(WINDOW, CLOSING, ());
            // A page that hangs must not keep the window open.
            async_runtime::spawn(async move {
                tokio::time::sleep(CLOSE_LIMIT).await;
                let _ = window.destroy();
            });
        }
    });
    save_window_state(window, db);
    Ok(())
}

/// `--color-app` of the interface, which shows until the page has painted.
fn background(theme: &Value, system: Option<Theme>) -> Color {
    let light = theme == "light" || theme == "system" && system == Some(Theme::Light);
    if light { Color(0xf7, 0xf8, 0xfa, 0xff) } else { Color(0x17, 0x19, 0x1a, 0xff) }
}

/// The saved place of the window, if a connected screen still shows it whole.
fn visible_bounds(app: &AppHandle, bounds: &Value) -> Option<[f64; 4]> {
    let number = |name: &str| bounds[name].as_f64();
    let (x, y, width, height) = (number("x")?, number("y")?, number("width")?, number("height")?);
    let shown = app.available_monitors().ok()?.iter().any(|monitor| {
        let scale = monitor.scale_factor();
        let origin: LogicalPosition<f64> = monitor.position().to_logical(scale);
        let size: LogicalSize<f64> = monitor.size().to_logical(scale);
        x >= origin.x && y >= origin.y && x + width <= origin.x + size.width && y + height <= origin.y + size.height
    });
    shown.then_some([x, y, width, height])
}

/// Remember size and place shortly after the user stops changing them.
fn save_window_state(window: WebviewWindow, db: Arc<Database>) {
    let changed = Arc::new(Notify::new());
    let notify = changed.clone();
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Resized(_) | WindowEvent::Moved(_)) {
            notify.notify_one();
        }
    });
    async_runtime::spawn(async move {
        loop {
            changed.notified().await;
            while tokio::time::timeout(WINDOW_SAVE_DELAY, changed.notified()).await.is_ok() {}
            // Fails once the window is gone.
            let Some(state) = window_state(&window) else { return };
            let _ = db.set_setting(WINDOW_STATE, &state.to_string());
        }
    });
}

fn window_state(window: &WebviewWindow) -> Option<Value> {
    let scale = window.scale_factor().ok()?;
    let position: LogicalPosition<f64> = window.outer_position().ok()?.to_logical(scale);
    let size: LogicalSize<f64> = window.inner_size().ok()?.to_logical(scale);
    let bounds = json!({ "x": position.x, "y": position.y, "width": size.width, "height": size.height });
    Some(json!({ "bounds": bounds, "maximized": window.is_maximized().ok()? }))
}

/// The bundled page, which Windows serves over http, or the development server.
fn is_own_page(url: &Url) -> bool {
    match (url.scheme(), url.host_str()) {
        ("tauri", Some("localhost")) => true,
        ("http" | "https", Some("tauri.localhost")) => true,
        ("http", Some("localhost")) => tauri::is_dev() && url.port() == Some(5199),
        _ => false,
    }
}

fn assert_own_page(window: &WebviewWindow) -> Result<(), String> {
    let own = window.label() == WINDOW && window.url().is_ok_and(|url| is_own_page(&url));
    if own { Ok(()) } else { Err("IPC sender rejected.".into()) }
}

fn open_in_browser(url: &str) {
    if url.starts_with("https://") {
        let _ = open::that_detached(url);
    }
}

#[tauri::command]
async fn ipc(
    window: WebviewWindow,
    ipc: State<'_, Arc<Ipc>>,
    channel: String,
    payload: Value,
) -> Result<Value, String> {
    assert_own_page(&window)?;
    Ok(ipc.call(&channel, payload).await)
}

#[tauri::command]
async fn confirm(window: WebviewWindow, message: String) -> Result<bool, String> {
    assert_own_page(&window)?;
    let app = window.app_handle().clone();
    let answer = on_main_thread(&app, move || {
        let dialog = AsyncMessageDialog::new()
            .set_parent(&window)
            .set_title("MongoG")
            .set_description(message)
            .set_level(MessageLevel::Warning)
            .set_buttons(MessageButtons::OkCancel);
        dialog.show()
    });
    Ok(answer.await == Some(MessageDialogResult::Ok))
}

#[tauri::command]
fn open_link(window: WebviewWindow, url: String) -> Result<(), String> {
    assert_own_page(&window)?;
    open_in_browser(&url);
    Ok(())
}

#[tauri::command]
fn show_window(window: WebviewWindow) -> Result<(), String> {
    assert_own_page(&window)?;
    window.show().map_err(|error| error.to_string())
}

#[tauri::command]
fn close_window(window: WebviewWindow) -> Result<(), String> {
    assert_own_page(&window)?;
    window.destroy().map_err(|error| error.to_string())
}

/// Dialogs must be created on the main thread; their answer is awaited here.
async fn on_main_thread<T, F>(app: &AppHandle, show: impl FnOnce() -> F + Send + 'static) -> Option<T>
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
{
    let (sender, receiver) = oneshot::channel();
    let start = move || {
        let _ = sender.send(show());
    };
    app.run_on_main_thread(start).ok()?;
    Some(receiver.await.ok()?.await)
}

struct NativeDialogs(AppHandle);

impl NativeDialogs {
    fn dialog(app: &AppHandle, title: Option<&str>) -> AsyncFileDialog {
        let mut dialog = AsyncFileDialog::new();
        if let Some(window) = app.get_webview_window(WINDOW) {
            dialog = dialog.set_parent(&window);
        }
        if let Some(title) = title { dialog.set_title(title) } else { dialog }
    }
}

impl Dialogs for NativeDialogs {
    fn open(&self, options: OpenDialog) -> DialogAnswer<Vec<PathBuf>> {
        let app = self.0.clone();
        Box::pin(async move {
            let handle = app.clone();
            let files = on_main_thread(&app, move || {
                let mut dialog = Self::dialog(&handle, options.title);
                for (name, extensions) in options.filters {
                    dialog = dialog.add_filter(name, extensions);
                }
                let one = (!options.multiple).then(|| dialog.clone().pick_file());
                let many = options.multiple.then(|| dialog.pick_files());
                async move {
                    match (one, many) {
                        (Some(one), _) => one.await.map(|file| vec![file]),
                        (_, Some(many)) => many.await,
                        _ => None,
                    }
                }
            });
            files.await.flatten().unwrap_or_default().iter().map(|file| file.path().to_owned()).collect()
        })
    }

    fn save(&self, options: SaveDialog) -> DialogAnswer<Option<PathBuf>> {
        let app = self.0.clone();
        Box::pin(async move {
            let handle = app.clone();
            let file = on_main_thread(&app, move || {
                let mut dialog = Self::dialog(&handle, options.title).set_file_name(options.filename);
                if let Some((name, extension)) = options.filter {
                    dialog = dialog.add_filter(name, &[extension]);
                }
                dialog.save_file()
            });
            file.await.flatten().map(|file| file.path().to_owned())
        })
    }
}
