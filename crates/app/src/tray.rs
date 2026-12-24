//! The tray icon (the menu bar icon on macOS).
//!
//! - A left click opens the DriveCraft window, or hides it when it is in front.
//! - A right click shows a menu: status, Sync now, Open DriveCraft folder,
//!   About DriveCraft, Quit.
//!
//! macOS and Windows use the `tray-icon` crate. Linux uses `ksni`: a
//! StatusNotifierItem on D-Bus, without GTK. KDE Plasma, Cinnamon, XFCE,
//! MATE, Budgie, LXQt, and Ubuntu show it. Plain GNOME shows it only with
//! the AppIndicator extension. Without a tray, `create` returns an error,
//! and DriveCraft works without a tray.

use std::sync::Arc;
use std::sync::mpsc::Sender;

/// Wakes the UI thread after an action (`wake::Wake::callback`).
pub type Wake = Arc<dyn Fn() + Send + Sync>;

// On other systems, nothing sends these actions, because there is no tray.
#[cfg_attr(
    not(any(target_os = "macos", target_os = "windows", target_os = "linux")),
    allow(dead_code)
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    /// The left click: show the window, or hide it when it is in front.
    Toggle,
    Open,
    SyncNow,
    OpenDrive,
    /// Show the window with the About dialog.
    About,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    UpToDate,
    Syncing,
    Error,
    Idle,
}

/// True when DriveCraft can hide its window and show it again from the
/// tray. On Linux, winit cannot hide a window on Wayland. There, closing the
/// window destroys it, the process continues without a window
/// (`App::run_without_window`), and the tray opens a new window.
pub fn hides_window() -> bool {
    #[cfg(target_os = "linux")]
    {
        // winit selects Wayland when one of these variables has a value.
        let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
        !set("WAYLAND_DISPLAY") && !set("WAYLAND_SOCKET")
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

/// The Lucide icon for a state.
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn svg_for(state: TrayState) -> &'static str {
    use crate::art;
    match state {
        TrayState::UpToDate => art::TRAY_DONE,
        TrayState::Syncing => art::TRAY_SYNCING,
        TrayState::Error => art::TRAY_ERROR,
        TrayState::Idle => art::TRAY_IDLE,
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod imp {
    use super::*;
    use crate::art;
    use drivecraft_core::i18n::{self, later, t};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    pub struct Tray {
        icon: TrayIcon,
        status: MenuItem,
        /// The other items, with their English text, to translate them
        /// again when the language changes.
        items: Vec<(MenuItem, &'static str)>,
        shown: Option<(TrayState, String)>,
        language: i18n::Lang,
    }

    fn icon_for(state: TrayState) -> Icon {
        let svg = svg_for(state);
        // macOS draws template icons in the menu bar color, so black is correct.
        // Windows shows the icon as it is, so use the accent color.
        let (color, size) = if cfg!(target_os = "macos") {
            ("#000000", 44)
        } else {
            ("#8B7CF6", 32)
        };
        let rgba = art::render(&art::lucide(svg, color), size);
        Icon::from_rgba(rgba.pixels, rgba.size, rgba.size).expect("valid tray icon")
    }

    pub fn create(wake: Wake, tx: Sender<TrayAction>) -> Result<Tray, String> {
        let item = |id: &str, english: &'static str| {
            (MenuItem::with_id(id, t(english), true, None), english)
        };
        let open = item("open", later("Open DriveCraft"));
        let status = MenuItem::with_id("status", t("Starting…"), false, None);
        let sync = item("sync", later("Sync now"));
        let drive = item("drive", later("Open DriveCraft folder"));
        let about = item("about", later("About DriveCraft"));
        let quit = item("quit", later("Quit DriveCraft"));
        let menu = Menu::new();
        menu.append_items(&[
            &open.0,
            &PredefinedMenuItem::separator(),
            &status,
            &sync.0,
            &drive.0,
            &PredefinedMenuItem::separator(),
            &about.0,
            &quit.0,
        ])
        .map_err(|e| e.to_string())?;

        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("DriveCraft");
        // macOS draws a template icon in the menu bar color (light or dark).
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(icon_for(TrayState::Idle));
        #[cfg(not(target_os = "macos"))]
        let builder = builder.with_icon(icon_for(TrayState::Idle));
        let icon = builder.build().map_err(|e| e.to_string())?;

        let (tx1, wake1) = (tx.clone(), wake.clone());
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = tx1.send(TrayAction::Toggle);
                wake1();
            }
        }));
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            let action = match event.id.0.as_str() {
                "open" => TrayAction::Open,
                "sync" => TrayAction::SyncNow,
                "drive" => TrayAction::OpenDrive,
                "about" => TrayAction::About,
                "quit" => TrayAction::Quit,
                _ => return,
            };
            let _ = tx.send(action);
            wake();
        })));

        Ok(Tray {
            icon,
            status,
            items: vec![open, sync, drive, about, quit],
            shown: None,
            language: i18n::language(),
        })
    }

    impl Tray {
        pub fn set_state(&mut self, state: TrayState, text: &str) {
            if self.language != i18n::language() {
                self.language = i18n::language();
                for (item, english) in &self.items {
                    item.set_text(t(english));
                }
            }
            if self
                .shown
                .as_ref()
                .is_some_and(|(s, t)| *s == state && t == text)
            {
                return;
            }
            if self.shown.as_ref().is_none_or(|(s, _)| *s != state) {
                #[cfg(target_os = "macos")]
                let _ = self.icon.set_icon_templated(Some(icon_for(state)));
                #[cfg(not(target_os = "macos"))]
                let _ = self.icon.set_icon(Some(icon_for(state)));
            }
            self.status.set_text(text);
            let _ = self.icon.set_tooltip(Some(format!("DriveCraft – {text}")));
            self.shown = Some((state, text.to_string()));
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use crate::art;
    use drivecraft_core::i18n::{self, t};
    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::StandardItem;
    use ksni::{Icon, MenuItem, ToolTip};

    pub struct Tray {
        handle: Handle<Item>,
        shown: Option<(TrayState, String)>,
        language: i18n::Lang,
    }

    /// The data of the tray item. ksni reads it on its own thread.
    struct Item {
        tx: Sender<TrayAction>,
        wake: Wake,
        icon: Vec<Icon>,
        status: String,
    }

    impl Item {
        fn send(&self, action: TrayAction) {
            let _ = self.tx.send(action);
            (self.wake)();
        }
    }

    /// The icon in two sizes. The panel selects the size. Linux panels can
    /// be light or dark, so use the accent color, as on Windows.
    fn icon_for(state: TrayState) -> Vec<Icon> {
        let svg = art::lucide(svg_for(state), "#8B7CF6");
        [32, 64]
            .into_iter()
            .map(|size| {
                let rgba = art::render(&svg, size);
                let mut data = rgba.pixels;
                // RGBA to ARGB32 in network byte order.
                for pixel in data.as_chunks_mut::<4>().0 {
                    pixel.rotate_right(1);
                }
                Icon {
                    width: rgba.size as i32,
                    height: rgba.size as i32,
                    data,
                }
            })
            .collect()
    }

    impl ksni::Tray for Item {
        fn id(&self) -> String {
            "io.github.fballiano.drivecraft".into()
        }

        fn title(&self) -> String {
            "DriveCraft".into()
        }

        /// The left click: show the window, or hide it when it is in front.
        fn activate(&mut self, _x: i32, _y: i32) {
            self.send(TrayAction::Toggle);
        }

        fn icon_pixmap(&self) -> Vec<Icon> {
            self.icon.clone()
        }

        fn tool_tip(&self) -> ToolTip {
            ToolTip {
                title: "DriveCraft".into(),
                description: self.status.clone(),
                ..Default::default()
            }
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            let item = |label: &str, action: TrayAction| -> MenuItem<Self> {
                StandardItem {
                    label: label.into(),
                    activate: Box::new(move |item: &mut Self| item.send(action)),
                    ..Default::default()
                }
                .into()
            };
            vec![
                item(t("Open DriveCraft"), TrayAction::Open),
                MenuItem::Separator,
                StandardItem {
                    label: self.status.clone(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
                item(t("Sync now"), TrayAction::SyncNow),
                item(t("Open DriveCraft folder"), TrayAction::OpenDrive),
                MenuItem::Separator,
                item(t("About DriveCraft"), TrayAction::About),
                item(t("Quit DriveCraft"), TrayAction::Quit),
            ]
        }
    }

    pub fn create(wake: Wake, tx: Sender<TrayAction>) -> Result<Tray, String> {
        let item = Item {
            tx,
            wake,
            icon: icon_for(TrayState::Idle),
            status: t("Starting…").into(),
        };
        // A Flatpak cannot own the D-Bus name `org.kde.StatusNotifierItem-*`.
        // Without a StatusNotifierWatcher, spawn returns an error.
        let handle = item
            .disable_dbus_name(drivecraft_core::flatpak::is_sandboxed())
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(Tray {
            handle,
            shown: None,
            language: i18n::language(),
        })
    }

    impl Tray {
        pub fn set_state(&mut self, state: TrayState, text: &str) {
            // ksni reads the menu again after an update, in the new language.
            let language = i18n::language();
            if self.language != language {
                self.language = language;
                self.handle.update(|_| {});
            }
            if self
                .shown
                .as_ref()
                .is_some_and(|(s, t)| *s == state && t == text)
            {
                return;
            }
            let icon = self
                .shown
                .as_ref()
                .is_none_or(|(s, _)| *s != state)
                .then(|| icon_for(state));
            let status = text.to_string();
            // ksni compares the properties after the update and tells the panel.
            self.handle.update(move |item| {
                if let Some(icon) = icon {
                    item.icon = icon;
                }
                item.status = status;
            });
            self.shown = Some((state, text.to_string()));
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
mod imp {
    use super::*;

    pub struct Tray;

    pub fn create(_wake: Wake, _tx: Sender<TrayAction>) -> Result<Tray, String> {
        Err("the tray icon is not available on this platform yet".into())
    }

    impl Tray {
        pub fn set_state(&mut self, _state: TrayState, _text: &str) {}
    }
}

pub use imp::{Tray, create};
