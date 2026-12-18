// SPDX-License-Identifier: AGPL-3.0-only
//! Tray icon (plan section 11): shows that Open Surround is running and
//! offers Open / Quit — nothing else, per the owner's choice.

use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Open,
    Quit,
}

/// Events from the tray, drained by the app's periodic tick.
#[derive(Debug, Clone, Default)]
pub struct TrayQueue(Arc<Mutex<Vec<TrayEvent>>>);

impl TrayQueue {
    pub fn push(&self, e: TrayEvent) {
        self.0.lock().expect("tray queue").push(e);
    }

    pub fn drain(&self) -> Vec<TrayEvent> {
        std::mem::take(&mut *self.0.lock().expect("tray queue"))
    }
}

/// Keeps the tray alive.
pub struct Tray {
    #[cfg(target_os = "linux")]
    _handle: Option<ksni::blocking::Handle<LinuxTray>>,
    #[cfg(any(windows, target_os = "macos"))]
    _icon: tray_icon::TrayIcon,
}

impl std::fmt::Debug for Tray {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tray")
    }
}

#[cfg(target_os = "linux")]
pub struct LinuxTray {
    queue: TrayQueue,
}

#[cfg(target_os = "linux")]
impl ksni::Tray for LinuxTray {
    fn id(&self) -> String {
        "org.bennas.opensurround".into()
    }

    fn title(&self) -> String {
        crate::APP_NAME.into()
    }

    fn icon_name(&self) -> String {
        "audio-speakers-symbolic".into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: format!("{} is running", crate::APP_NAME),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.queue.push(TrayEvent::Open);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: format!("Open {}", crate::APP_NAME),
                activate: Box::new(|t: &mut Self| t.queue.push(TrayEvent::Open)),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|t: &mut Self| t.queue.push(TrayEvent::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

impl Tray {
    /// Start the tray. Returns `None` where no tray host is available (the
    /// app then quits when its window closes).
    pub fn start(queue: TrayQueue) -> Option<Tray> {
        #[cfg(target_os = "linux")]
        {
            use ksni::blocking::TrayMethods;
            let handle = LinuxTray { queue }.spawn().ok()?;
            Some(Tray {
                _handle: Some(handle),
            })
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            native::start(queue)
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        {
            let _ = queue;
            None
        }
    }

    /// Whether the tray must be created from the UI thread after the event
    /// loop is running (Windows / macOS), rather than at boot.
    pub const fn deferred() -> bool {
        cfg!(any(windows, target_os = "macos"))
    }
}

/// The tray icon picture: a speaker with sound waves, drawn in code so no
/// image files are needed. RGBA, `size`×`size`.
pub fn icon_rgba(size: u32) -> Vec<u8> {
    let n = size as f32;
    let mut px = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = ((x as f32 + 0.5) / n, (y as f32 + 0.5) / n);
            // Speaker body and cone.
            let body = (0.12..0.32).contains(&fx) && (0.38..0.62).contains(&fy);
            let cone = (0.32..0.5).contains(&fx) && (fy - 0.5).abs() < 0.12 + (fx - 0.32) * 1.3;
            // Two arcs around the cone.
            let d = ((fx - 0.42).powi(2) + (fy - 0.5).powi(2)).sqrt();
            let right = fx > 0.55;
            let arc = right && ((d - 0.24).abs() < 0.04 || (d - 0.38).abs() < 0.04);
            if body || cone || arc {
                let i = ((y * size + x) * 4) as usize;
                // Accent blue, opaque.
                px[i..i + 4].copy_from_slice(&[0x5b, 0x6b, 0xf5, 0xff]);
            }
        }
    }
    px
}

#[cfg(any(windows, target_os = "macos"))]
mod native {
    use super::{Tray, TrayEvent, TrayQueue};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    pub fn start(queue: TrayQueue) -> Option<Tray> {
        let open = MenuItem::new(format!("Open {}", crate::APP_NAME), true, None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        menu.append(&open).ok()?;
        menu.append(&PredefinedMenuItem::separator()).ok()?;
        menu.append(&quit).ok()?;
        let icon = Icon::from_rgba(super::icon_rgba(32), 32, 32).ok()?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(format!("{} is running", crate::APP_NAME))
            .with_icon(icon)
            .with_menu_on_left_click(cfg!(target_os = "macos"))
            .build()
            .ok()?;
        let (open_id, quit_id) = (open.id().clone(), quit.id().clone());
        let q = queue.clone();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
            if e.id == open_id {
                q.push(TrayEvent::Open);
            } else if e.id == quit_id {
                q.push(TrayEvent::Quit);
            }
        })));
        // Windows: left click opens the window.
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                queue.push(TrayEvent::Open);
            }
        }));
        Some(Tray { _icon: tray })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn icon_has_the_right_size_and_some_pixels() {
        let px = super::icon_rgba(32);
        assert_eq!(px.len(), 32 * 32 * 4);
        let lit = px.chunks(4).filter(|p| p[3] == 0xff).count();
        assert!(lit > 80 && lit < 700, "{lit} pixels drawn");
    }
}
