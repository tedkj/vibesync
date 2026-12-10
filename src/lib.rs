//! VibeSync: two folders, kept the same, with a preview first. A VibeWare app: Rust and Slint on
//! the software renderer, one small exe, no runtime beside it.
//!
//! The engine (`scan`, `state`, `plan`, `run`, `copy`, `versions`, `pair`) is plain Rust;
//! `controller` owns every decision of the window; `ui/*.slint` only lays out.

pub mod check;
pub mod cli;
// The command line's shared plumbing is the vibeware-cli library, the same for every
// VibeWare app; the module names are the ones these files had here.
pub use vibeware_cli::{cli_core, cli_guard, cli_runs};
pub mod controller;
pub mod copy;
pub mod dialogs;
pub mod exclude;
pub mod format;
pub mod held;
pub mod host;
pub mod launch;
pub mod pair;
pub mod plan;
pub mod portable;
pub mod prefs;
pub mod run;
pub mod scan;
pub mod state;
pub mod text;
pub mod time;
pub mod trust;
pub mod versions;


use serde::{Deserialize, Serialize};
use slint::ComponentHandle;

slint::include_modules!();

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What the window remembers between runs (prefs.json in %APPDATA%\com.tedkj.vibesync).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// "dark" or "light" once the user has picked one; until then the system's choice.
    pub theme: Option<String>,
    /// The pair shown last (shown again at the next start).
    pub last_pair: Option<String>,
}

impl Prefs {
    pub fn dark(&self) -> bool {
        match self.theme.as_deref() {
            Some("dark") => true,
            Some("light") => false,
            _ => host::system_dark(),
        }
    }
}

/// The window with its basics wired: theme, About, copying. The app's own controller adds the rest
/// (the theme switch too: one handler, it saves through the controller's `remember`).
pub fn window(prefs: prefs::Store<Prefs>) -> Result<AppWindow, slint::PlatformError> {
    let ui = AppWindow::new()?;
    let p = prefs.load();
    ui.global::<Theme>().set_dark(p.dark());
    ui.set_version(VERSION.into());
    ui.on_copy_text(|t| host::copy_text(&t).is_ok());
    ui.global::<Fmt>().on_elide(|s, n| format::elide_middle(&s, n.max(1) as usize).into());
    Ok(ui)
}
