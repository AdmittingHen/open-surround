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
        "Open Surround".into()
    }

    fn icon_name(&self) -> String {
        "audio-speakers-symbolic".into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Open Surround is running".into(),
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
                label: "Open Open Surround".into(),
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
        #[cfg(not(target_os = "linux"))]
        {
            // Windows / macOS trays are added with their backends (M5/M6).
            let _ = queue;
            None
        }
    }
}
