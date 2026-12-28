#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![deny(unsafe_code)]
//! Windows lifecycle and a deliberately small IPC surface. No shell plugin,
//! arbitrary HTTP, file commands or service credentials are exposed to the DOM.
mod verify;
use anime_field::{home, production};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::Write,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tauri::{
    AppHandle, Manager, State, WebviewWindow, WebviewWindowBuilder, WindowEvent,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

struct Desktop {
    verify: Option<PathBuf>,
    writers: Arc<AtomicUsize>,
}
struct InFlight(Arc<AtomicUsize>);
impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[tauri::command]
async fn request(state: State<'_, Desktop>, method: String, input: Value) -> Result<Value, String> {
    let test = state.verify.is_some();
    let active = if matches!(method.as_str(), "plan" | "confirm" | "cancel") {
        if test {
            return Err("read_only".into());
        }
        if state
            .writers
            .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("busy".into());
        }
        Some(InFlight(state.writers.clone()))
    } else {
        None
    };
    tauri::async_runtime::spawn_blocking(move || {
        let _active = active;
        production::request(&method, &input, test).map_err(|e| e.0.to_owned())
    })
    .await
    .map_err(|_| "worker_failed".to_string())?
}
#[tauri::command]
fn mode(state: State<'_, Desktop>) -> Value {
    json!({"verify":state.verify.is_some(),"version":env!("CARGO_PKG_VERSION")})
}
#[tauri::command]
fn zoom(win: WebviewWindow, percent: u16) -> Result<Value, ()> {
    if !(75..=200).contains(&percent) {
        return Err(());
    }
    win.set_zoom(f64::from(percent) / 100.).map_err(|_| ())?;
    let size = win.outer_size().map_err(|_| ())?;
    Ok(json!([size.width, size.height]))
}
#[tauri::command]
fn compact(win: WebviewWindow, state: State<'_, Desktop>) -> Result<(), ()> {
    if state.verify.is_none() {
        return Err(());
    }
    win.set_size(tauri::LogicalSize::new(600.0, 480.0))
        .map_err(|_| ())
}
#[tauri::command]
async fn capture(
    win: WebviewWindow,
    state: State<'_, Desktop>,
    name: String,
) -> Result<(), String> {
    let dir = state.verify.as_ref().ok_or("verification_only")?;
    verify::capture(win, dir, &name)
        .await
        .map_err(|_| "capture_failed".into())
}
#[tauri::command]
fn finish(app: AppHandle, state: State<'_, Desktop>, report: Value) -> Result<(), ()> {
    let dir = state.verify.as_ref().ok_or(())?;
    let data = serde_json::to_vec_pretty(&report).map_err(|_| ())?;
    if data.len() > 64000 {
        return Err(());
    }
    let mut f = File::create_new(dir.join("check.json")).map_err(|_| ())?;
    f.write_all(&data)
        .and_then(|_| f.sync_all())
        .map_err(|_| ())?;
    app.exit(i32::from(report["ok"] != true));
    Ok(())
}
fn show(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}
#[tauri::command]
fn quit(app: AppHandle) -> Result<(), String> {
    if app.state::<Desktop>().writers.load(Ordering::SeqCst) > 0 {
        return Err("busy".into());
    }
    app.exit(0);
    Ok(())
}
fn tray(app: &AppHandle) -> tauri::Result<()> {
    let item = |id, label| MenuItem::with_id(app, id, label, true, None::<&str>);
    let open = item("open", "打开番剧控制台")?;
    let status = item("status", "查看同步状态")?;
    let exit = item("exit", "退出桌面端（保留定时整理）")?;
    let menu = Menu::with_items(app, &[&open, &status, &exit])?;
    let mut b = TrayIconBuilder::with_id("ac02")
        .tooltip("番剧控制台 · AC02")
        .menu(&menu)
        .show_menu_on_left_click(false);
    if let Some(icon) = app.default_window_icon() {
        b = b.icon(icon.clone());
    }
    b.on_menu_event(|app, event| match event.id.as_ref() {
        "open" => show(app),
        "status" => {
            show(app);
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.eval("window.dispatchEvent(new Event('ac02:status'))");
            }
        }
        "exit" => quit(app.clone()).unwrap_or_else(|_| show(app)),
        _ => (),
    })
    .on_tray_icon_event(|tray, event| {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        ) {
            show(tray.app_handle());
        }
    })
    .build(app)?;
    Ok(())
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let (hidden, test) = match args.as_slice() {
        [] => (false, false),
        [s] if s == "--tray" => (true, false),
        [s] if s == "--verify" => (true, true),
        _ => return Err("unknown option".into()),
    };
    let root = home()?;
    let lock = root.join(if test {
        "test-live.lock"
    } else {
        "production-desktop.lock"
    });
    let signal = root.join("production-show.request");
    let _lock = match File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(0x0020_0000)
        .open(lock)
    {
        Ok(file) if file.metadata()?.file_attributes() & 0x400 == 0 => file,
        Err(e) if !hidden && e.raw_os_error() == Some(32) => {
            let _ = File::create_new(signal);
            return Ok(());
        }
        _ => return Err("desktop in use".into()),
    };
    let verify = if test {
        let out = root.join(format!("verify-{}", std::process::id()));
        fs::create_dir(&out)?;
        Some(out)
    } else {
        None
    };
    let profile = verify
        .clone()
        .unwrap_or_else(|| root.clone())
        .join("webview-live");
    if !profile.try_exists()? {
        fs::create_dir(&profile)?;
    }
    let m = fs::symlink_metadata(&profile)?;
    if !m.is_dir() || m.file_attributes() & 0x400 != 0 {
        return Err("invalid profile".into());
    }
    let state = Desktop {
        verify,
        writers: Arc::new(AtomicUsize::new(0)),
    };
    tauri::Builder::default().manage(state)
 .invoke_handler(tauri::generate_handler![mode,request,zoom,compact,capture,finish,quit])
 .setup(move|app|{
  if !test{tray(app.handle())?;}
  let win=WebviewWindowBuilder::new(app,"main",tauri::WebviewUrl::App("index.html".into()))
   .title("番剧控制台 · AC02").inner_size(1280.,820.).min_inner_size(560.,420.)
   .visible(!hidden).focused(!hidden).data_directory(profile).disable_drag_drop_handler()
   .additional_browser_args("--disable-background-networking --disable-sync --no-first-run --host-resolver-rules=\"MAP * ~NOTFOUND, EXCLUDE tauri.localhost, EXCLUDE ipc.localhost\"")
   .on_navigation(|url|matches!(url.scheme(),"http"|"https") && url.host_str()==Some("tauri.localhost") && url.port().is_none() && matches!(url.path(),"/"|"/index.html"))
   .on_new_window(|_,_|tauri::webview::NewWindowResponse::Deny).build()?;
  let window=win.clone();win.on_window_event(move|event|if let WindowEvent::CloseRequested{api,..}=event{api.prevent_close();let _=window.hide();});
  if !test{
   let app=app.handle().clone();
   std::thread::spawn(move||loop{
    std::thread::sleep(Duration::from_millis(600));
    if fs::symlink_metadata(&signal).is_ok_and(|m|m.is_file()&&m.len()==0&&m.file_attributes()&0x400==0)&&fs::remove_file(&signal).is_ok(){show(&app);}
   });
  }
  Ok(())
 }).run(tauri::generate_context!())?;
    Ok(())
}
