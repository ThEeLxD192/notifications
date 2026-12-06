//! org.freedesktop.Notifications on the session bus (the desktop
//! notifications spec, 1.2): what notify-send and the apps talk to.

use crate::model::Action;
use crate::model::Incoming;
use crate::model::Signal;
use crate::model::Urgency;
use crate::shared::Shared;
use crate::store;
use std::collections::HashMap;
use std::sync::Arc;
use zbus::zvariant::OwnedValue;
use zbus::zvariant::Value;

const PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.freedesktop.Notifications";

struct Server {
    shared: Arc<Shared>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    fn get_capabilities(&self) -> Vec<&'static str> {
        // No body markup or images in the body: apps then send plain text.
        vec!["actions", "body", "icon-static", "persistence"]
    }

    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let hint = |names: &[&str]| names.iter().find_map(|n| hints.get(*n));
        let text = |names: &[&str]| hint(names).and_then(|v| as_str(v)).unwrap_or_default();
        let flag = |name: &str| hint(&[name]).is_some_and(|v| as_bool(v));

        let mut app_icon = strip_file_url(&app_icon);
        if app_icon.is_empty() {
            app_icon = desktop_icon(&text(&["desktop-entry"])).unwrap_or_default();
        }
        // Raw pixels win over a path (the spec's order); saved once the id
        // is known.
        let raw = hint(&["image-data", "image_data", "icon_data"]).and_then(|v| raw_image(v));
        let incoming = Incoming {
            app_name,
            replaces_id,
            app_icon,
            summary,
            body,
            // Pairs: identifier, then its label.
            actions: actions.chunks(2).filter(|c| c.len() == 2).map(|c| Action { identifier: c[0].clone(), text: c[1].clone() }).collect(),
            urgency: hint(&["urgency"]).and_then(|v| as_byte(v)).map(Urgency::from_byte),
            image: if raw.is_some() { String::new() } else { strip_file_url(&text(&["image-path", "image_path"])) },
            transient: flag("transient"),
            resident: flag("resident"),
            expire_timeout,
        };
        let dir = self.shared.dir.clone();
        self.shared.change(|model, _| {
            let id = model.notify(incoming);
            if let Some(raw) = raw
                && let Some(path) = store::save_image(&dir, id, &raw)
            {
                model.set_image(id, path);
            }
            id
        })
    }

    fn close_notification(&self, id: u32) {
        self.shared.change(|model, signals| signals.extend(model.close_from_app(id)));
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        ("notifications".into(), "local".into(), env!("CARGO_PKG_VERSION").into(), "1.2".into())
    }
}

fn as_str(v: &OwnedValue) -> Option<String> {
    match &**v {
        Value::Str(s) => Some(s.as_str().to_owned()),
        _ => None,
    }
}

fn as_bool(v: &OwnedValue) -> bool {
    match &**v {
        Value::Bool(b) => *b,
        Value::U8(n) => *n != 0,
        Value::I32(n) => *n != 0,
        Value::U32(n) => *n != 0,
        _ => false,
    }
}

fn as_byte(v: &OwnedValue) -> Option<u8> {
    match &**v {
        Value::U8(n) => Some(*n),
        Value::I32(n) => u8::try_from(*n).ok(),
        Value::U32(n) => u8::try_from(*n).ok(),
        _ => None,
    }
}

fn strip_file_url(value: &str) -> String {
    value.strip_prefix("file://").unwrap_or(value).to_owned()
}

/// The Icon= of the app's desktop file (the desktop-entry hint).
fn desktop_icon(entry: &str) -> Option<String> {
    if entry.is_empty() || entry.contains('/') {
        return None;
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let data_home = std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| format!("{home}/.local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    std::iter::once(data_home.as_str())
        .chain(data_dirs.split(':'))
        .map(|dir| format!("{dir}/applications/{entry}.desktop"))
        .find_map(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.lines().find_map(|l| l.strip_prefix("Icon=").map(|s| s.trim().to_owned())))
}

/// image-data: (width, height, rowstride, has_alpha, bits_per_sample,
/// channels, data), 8-bit RGB or RGBA rows.
fn raw_image(v: &OwnedValue) -> Option<image::RgbaImage> {
    let Value::Structure(s) = &**v else { return None };
    let f = s.fields();
    let int = |i: usize| match f.get(i)? {
        Value::I32(n) => Some(*n),
        _ => None,
    };
    let (width, height, rowstride) = (int(0)?, int(1)?, int(2)?);
    let channels = int(5)?;
    if int(4)? != 8 || !(channels == 3 || channels == 4) || width <= 0 || height <= 0 || width > 4096 || height > 4096 {
        return None;
    }
    let Value::Array(array) = f.get(6)? else { return None };
    let data: Vec<u8> = array
        .iter()
        .map(|b| match b {
            Value::U8(n) => Some(*n),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let (w, h, stride, ch) = (width as usize, height as usize, rowstride as usize, channels as usize);
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = data.get(y * stride..y * stride + w * ch)?;
        for px in row.chunks(ch) {
            rgba.extend_from_slice(&[px[0], px[1], px[2], if ch == 4 { px[3] } else { 255 }]);
        }
    }
    image::RgbaImage::from_raw(width as u32, height as u32, rgba)
}

/// Takes the name and serves the interface. Fails if another notification
/// server has the name (the Quickshell bar used to be one).
pub fn serve(shared: Arc<Shared>) -> zbus::Result<zbus::blocking::Connection> {
    zbus::blocking::connection::Builder::session()?
        .serve_at(PATH, Server { shared })?
        .name("org.freedesktop.Notifications")?
        .build()
}

/// Sends the signals the model queued, on a thread of their own.
pub fn emit_signals(conn: zbus::blocking::Connection, signals: std::sync::mpsc::Receiver<Signal>) {
    std::thread::spawn(move || {
        for signal in signals {
            let result = match &signal {
                Signal::Closed(id, reason) => conn.emit_signal(None::<()>, PATH, INTERFACE, "NotificationClosed", &(*id, *reason as u32)),
                Signal::ActionInvoked(id, action) => conn.emit_signal(None::<()>, PATH, INTERFACE, "ActionInvoked", &(*id, action.as_str())),
            };
            if let Err(e) = result {
                log::warn!("could not send {signal:?}: {e}");
            }
        }
    });
}
