// VibeSync: one process, no browser engine, the software renderer.
#![windows_subsystem = "windows"]

use slint::ComponentHandle;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use vibesync::controller::{App, Env, Shell};

thread_local! {
    /// The controller, for the wake-ups posted from other threads.
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

struct WindowsShell {
    ui: slint::Weak<vibesync::AppWindow>,
}

impl WindowsShell {
    /// The window's HWND: Windows' own dialogs are modal to it.
    fn owner(&self) -> Option<isize> {
        use slint::winit_030::WinitWindowAccessor;
        use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let ui = self.ui.upgrade()?;
        ui.window()
            .with_winit_window(|w| match w.window_handle().ok()?.as_raw() {
                RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
                _ => None,
            })
            .flatten()
    }
}

impl Shell for WindowsShell {
    fn pick_folder(&self, title: &str, start: Option<PathBuf>, done: Box<dyn FnOnce(Option<PathBuf>) + Send>) {
        vibesync::dialogs::pick_folder(self.owner(), title, start, done);
    }

    fn reveal(&self, path: &Path) -> Result<(), String> {
        vibesync::host::reveal(path, false)
    }
}

#[cfg(feature = "dev-hooks")]
fn dev_steps(app: &Rc<App>) -> Option<slint::Timer> {
    let home = std::env::var_os("VIBESYNC_DEV_HOME")?;
    std::env::var_os("VIBESYNC_DEV_COMPARE")?;
    let sync = std::env::var_os("VIBESYNC_DEV_SYNC").is_some();
    let log = move |what: &str| {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(PathBuf::from(&home).join("dev.log")) {
            let _ = writeln!(f, "{} {what}", vibesync::time::now());
        }
    };
    let (a, step) = (app.clone(), std::cell::Cell::new(0));
    let t = slint::Timer::default();
    t.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(200), move || match step.get() {
        0 => {
            a.compare();
            step.set(1);
        }
        1 if !a.busy() && a.plan_now().is_some() => {
            log(&format!("compared {} rows", a.plan_now().map(|p| p.rows.len()).unwrap_or(0)));
            if sync {
                a.sync();
            }
            step.set(2);
        }
        2 if sync && !a.busy() && a.report_now().is_some() => {
            log(&format!("synced: {}", a.report_now().map(|r| r.message).unwrap_or_default()));
            step.set(3);
        }
        _ => {}
    });
    Some(t)
}

/// The real release-list fetcher (WinHTTP), the exe's alone: it is in no test build, not the
/// lib's, not the integration tests', not this exe's own unit tests', so no test can go online
/// (tests/pe.rs checks this line).
#[cfg(not(test))]
mod net;

/// The window's Win32 handle, for `host::fit_to_work_area`.
fn hwnd_of(w: &slint::winit_030::winit::window::Window) -> Option<isize> {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match w.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

fn main() -> Result<(), slint::PlatformError> {
    // DLL hardening, first of all: every DLL loaded from here on comes from
    // System32, never from the exe's own folder (the per-user install folder, which the user's
    // own programs can write). The static imports are covered by the link flag
    // /DEPENDENTLOADFLAG:0x800 (build.rs).
    // SAFETY: a process-wide setting with a valid flag; nothing has been loaded by name yet.
    unsafe {
        use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
    // No Windows "No Disk" box: a file call on an empty card reader or drive gets its error back
    // instead of a modal box. tests/pe.rs checks this block comes next.
    // SAFETY: a process-wide setting with a valid flag, the bits already set kept.
    unsafe {
        use windows_sys::Win32::System::Diagnostics::Debug::{GetErrorMode, SEM_FAILCRITICALERRORS, SetErrorMode};
        SetErrorMode(GetErrorMode() | SEM_FAILCRITICALERRORS);
    }
    // The command line is `VibeSync.exe` (the installer, its finish page and the Start menu pass
    // nothing), or files dropped on it (the window, and a toast that they were left alone:
    // launch.rs). Anything else, an option above all, ends the process before any window or file
    // (exit code 2). args_os: an argument that is not Unicode must not panic (panic = abort ends
    // the app).
    let raw: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let dropped = match vibesync::launch::start(&raw) {
        vibesync::launch::Start::Window => None,
        vibesync::launch::Start::Dropped(note) => Some(note),
        vibesync::launch::Start::Refused => std::process::exit(2),
    };
    // Portable or installed, decided once from the exe's final path (a junction or subst drive
    // resolved), before any store is made: a portable copy keeps everything in VibeSync-data
    // beside the exe; one whose folder cannot be written reads what is there and writes nothing.
    let exe = vibesync::portable::final_path(&std::env::current_exe().unwrap_or_default());
    #[allow(unused_mut)]
    let mut mode = vibesync::portable::detect(&exe);
    let installed = vibesync::host::paths();
    let beside = exe.parent().map(vibesync::portable::paths);
    #[allow(unused_mut)]
    let (mut paths, mut also) = match mode.dir() {
        Some(dir) => (vibesync::portable::paths(dir), vec![installed.config, installed.local_data]),
        None => (installed, beside.map(|b| vec![b.config, b.local_data]).unwrap_or_default()),
    };
    // Live checks and measurements only: the app's folders in a place of the developer's choosing,
    // so nothing touches the real profile. It wins over portable. Never in a shipped build.
    #[cfg(feature = "dev-hooks")]
    if let Some(home) = std::env::var_os("VIBESYNC_DEV_HOME").map(std::path::PathBuf::from) {
        paths = vibesync::host::Paths { config: home.join("config"), local_data: home.join("local") };
        mode = vibesync::portable::Mode::Installed;
        also = Vec::new();
    }
    // The probe hands back the value it was asked about, and `main` goes on with that one only: the
    // old binding is gone (`dev_probe`).
    #[cfg(feature = "dev-hooks")]
    let paths = dev_probe(paths);
    // Only a copy on a removable disk keeps its own drive's folders without the letter.
    let stick = mode.portable() && vibesync::portable::on_removable(&exe);
    let file = paths.config.join("prefs.json");
    let prefs = if mode.read_only() { vibesync::prefs::Store::memory_only(file) } else { vibesync::prefs::Store::new(file) };
    let ui = vibesync::window(prefs.clone())?;
    // The one place that names the real release-list fetcher (tests/pe.rs checks it): every test
    // hands the controller a fake, so no test goes online. This exe's unit-test build has no
    // `net` and never runs `main`: it gets a stand-in that fetches nothing.
    #[cfg(not(test))]
    let fetch = std::sync::Arc::new(net::fetch_release_list);
    #[cfg(test)]
    let fetch = std::sync::Arc::new(|_: &str| vibesync::check::Fetched::Failed("a test build has no fetcher".into()));
    // The exe's identity as this process started from it, taken now, before an install could
    // replace it, and handed to every check.
    let started = vibesync::trust::exe_identity();
    let env = Env {
        config: paths.config.clone(),
        local: paths.local_data.clone(),
        zone: Arc::new(vibesync::time::WindowsZone),
        clock: Rc::new(vibesync::time::now),
        shell: Rc::new(WindowsShell { ui: ui.as_weak() }),
        // From any thread: run the app's pump on the UI thread.
        wake: Arc::new(|| {
            let _ = slint::invoke_from_event_loop(|| {
                APP.with(|a| {
                    let app = a.borrow().clone();
                    if let Some(app) = app {
                        app.pump();
                        app.refresh();
                    }
                })
            });
        }),
        step_hook: None,
        // The shell can take a moment: never on the window's thread.
        open_url: Box::new(|u| {
            let u = u.to_string();
            std::thread::spawn(move || {
                let _ = vibesync::host::open_url(&u);
            });
        }),
        inspect: Arc::new(move |installed: &bool| vibesync::trust::inspect_from(started, &vibesync::trust::own_exe(), *installed)),
        fetch,
        release: vibesync::check::Release::this(),
        stick,
        place: mode,
        also,
    };
    let app = App::new(&ui, env, prefs.clone());
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));
    app.boot();
    if let Some(note) = dropped {
        app.toast(note, vibesync::ToastKind::Info);
    }
    // Live checks and measurements (dev-hooks): compare the shown pair a moment after start
    // (VIBESYNC_DEV_COMPARE), then sync it (VIBESYNC_DEV_SYNC); each step done is a line in
    // VIBESYNC_DEV_HOME\dev.log.
    #[cfg(feature = "dev-hooks")]
    let _dev = dev_steps(&app);
    // The window opens at its preferred size; on a small or highly scaled screen that runs past
    // the taskbar, so the first window event once it is on screen fits it into the monitor's work
    // area, once.
    let fitted = std::cell::Cell::new(false);
    {
        use slint::winit_030::{EventResult, WinitWindowAccessor};
        use vibesync::host;
        ui.window().on_winit_window_event(move |window, _| {
            if !fitted.get() && window.with_winit_window(hwnd_of).flatten().and_then(host::fit_to_work_area).is_some() {
                fitted.set(true);
            }
            EventResult::Propagate
        });
    }
    let ran = ui.run();
    APP.with(|a| *a.borrow_mut() = None);
    // What is still unwritten goes onto the file as it is now; a file that cannot be read now
    // gets nothing (the change is lost, the other instance's prefs are not). Waited for at most
    // two seconds, then given up with nothing written after (a prefs file on a dead share). The
    // staged pair changes (pairs.json, beside the prefs) the same, at the same time, so the exit
    // waits two seconds at most for both.
    let pairs = app.pairs_store();
    let pairs_saved = std::thread::spawn(move || pairs.finish(vibesync::prefs::EXIT_WAIT));
    prefs.finish(vibesync::prefs::EXIT_WAIT);
    let _ = pairs_saved.join();
    ran
}

/// Live checks only: with VIBESYNC_DEV_PROBE set, `main` writes the
/// app's data folders, one a line on stdout, and ends (exit 0) right after the dev home, before
/// any of them is used and before any window. Else it hands back the value it was given,
/// unchanged, and `main` goes on with it (`let paths = dev_probe(paths);`), so the folders the
/// probe names are the ones `main` uses. tests/pe.rs asks this before it starts the exe for real
/// (`run_exe`): every folder must be inside the scratch dev home it gave, so an override that is
/// gone, compiled out or too late fails there, by what the exe does.
#[cfg(feature = "dev-hooks")]
fn dev_probe(paths: vibesync::host::Paths) -> vibesync::host::Paths {
    use std::io::Write;
    if std::env::var_os("VIBESYNC_DEV_PROBE").is_some() {
        let mut out = std::io::stdout().lock();
        for f in [&paths.config, &paths.local_data] {
            let _ = writeln!(out, "{}", f.display());
        }
        let _ = out.flush();
        std::process::exit(0);
    }
    paths
}
