//! Notification daemon for Hyprland, apart from the bar (like dunst
//! was): it owns org.freedesktop.Notifications, shows the toasts with
//! egui on a layer-shell surface, and keeps the history in
//! `$XDG_STATE_HOME/notifications/state.json`, which the bar reads for its
//! bell, unread count and history popup. The bar acts through `notifctl`.
//!
//! `notifctl daemon` runs it (systemd starts it, also on D-Bus activation);
//! `notifctl daemon --headless` does everything but draw (for tests).

mod ctl;
mod dbus;
mod model;
mod shared;
mod store;
mod toasts;

use egui_wayland::Application;
use egui_wayland::EguiSurfaceState;
use egui_wayland::WaylandEvent;
use shared::LoopEvent;
use shared::Shared;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::Anchor;
use smithay_client_toolkit::shell::wlr_layer::KeyboardInteractivity;
use smithay_client_toolkit::shell::wlr_layer::Layer;
use smithay_client_toolkit::shell::wlr_layer::LayerSurface;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

/// Under the bar (6 px margin + 34 px bar) with an 8 px gap, as before.
const MARGIN_TOP: i32 = 6 + 34 + 8;
const MARGIN_RIGHT: i32 = 12;
const MARGIN_BOTTOM: i32 = 12;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,usvg=error")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["daemon"] => daemon(false),
        ["daemon", "--headless"] => daemon(true),
        ["--snapshot", file] => {
            let mut view = toasts::Toasts::sample();
            let (w, h) = (toasts::WIDTH as u32, 700);
            if let Err(e) = egui_wayland::snapshot::save(std::path::Path::new(file), w, h, false, |ui| view.ui(ui, None)) {
                eprintln!("notifctl: {e}");
                std::process::exit(1);
            }
        }
        [] | ["-h" | "--help"] => println!("{}", ctl::USAGE),
        ["-V" | "--version"] => println!("notifctl {}", env!("CARGO_PKG_VERSION")),
        _ => match ctl::send(&args) {
            Ok(reply) if reply == "ok" => {}
            Ok(reply) => {
                eprintln!("notifctl: {}", reply.trim_start_matches("error: "));
                std::process::exit(1);
            }
            Err(e) => {
                eprintln!("notifctl: {e}");
                std::process::exit(1);
            }
        },
    }
}

fn daemon(headless: bool) {
    let dir = store::state_dir();
    let model = store::load(&dir);
    store::prune_images(&dir, &model);
    store::save(&dir, &model);

    let (tx, rx) = std::sync::mpsc::channel::<LoopEvent>();
    let (signal_tx, signal_rx) = std::sync::mpsc::channel();
    let shared = Arc::new(Shared::new(model, dir, tx.clone(), signal_tx));

    let conn = match dbus::serve(shared.clone()) {
        Ok(conn) => conn,
        Err(zbus::Error::NameTaken) => {
            eprintln!("notifctl: another notification server is running (org.freedesktop.Notifications is taken)");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("notifctl: D-Bus: {e}");
            std::process::exit(1);
        }
    };
    dbus::emit_signals(conn.clone(), signal_rx);
    let _ctl = match ctl::serve(shared.clone()) {
        Ok(server) => Some(server),
        Err(e) => {
            log::warn!("no control socket: {e}");
            None
        }
    };

    if headless {
        // Everything but the toasts; runs until killed.
        for _ in rx {}
        return;
    }

    let mut app = Application::new(move |token| {
        let _ = tx.send(LoopEvent::Wayland(token));
    });
    app.run_dispatcher();
    let mut view = toasts::Toasts::new();
    let mut surface: Option<EguiSurfaceState<LayerSurface>> = None;
    let mut input: Option<egui::Rect> = None;
    // Frames are asked for only once the compositor has sized the surface.
    let mut configured = false;

    loop {
        let wait = view.next_wakeup(Instant::now()).unwrap_or(Duration::from_secs(3600));
        // A change or a timer asks for a frame; Wayland events never do:
        // drawing makes the compositor send events back (buffer release,
        // frame done), and a frame for each would loop at the refresh rate.
        let (events, tick) = match rx.recv_timeout(wait) {
            Ok(LoopEvent::Wayland(token)) => (app.dispatch_pending(token), false),
            Ok(LoopEvent::Changed) => (Vec::new(), true),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => (Vec::new(), true),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if app.is_disconnected() {
            // Hyprland is gone: systemd starts a new daemon in the next session.
            break;
        }

        for id in view.expired(Instant::now()) {
            shared.change(|m, s| s.extend(m.hide_toast(id)));
        }
        view.sync(&shared, Instant::now());

        // The surface exists only while something is on screen.
        if view.wants_surface(Instant::now()) {
            if surface.is_none() {
                surface = Some(open_surface(&app));
                view.new_surface();
                input = None;
                configured = false;
            }
        } else if surface.take().is_some() {
            continue;
        }
        let Some(s) = surface.as_mut() else { continue };

        if events.iter().any(|e| matches!(e, WaylandEvent::LayerShellClosed(_))) {
            // Its monitor went away: a new one opens on the next change.
            surface = None;
            continue;
        }
        configured |= events.iter().any(|e| matches!(e, WaylandEvent::LayerShellConfigure(..)));
        s.handle_events(&mut app, &events, &mut |ui| view.ui(ui, Some(&shared)));
        // A change or a timer: a new frame (Wayland events draw their own,
        // and egui asks for more while animating).
        if configured && tick {
            s.request_frame();
        }

        // Only the toasts take clicks; the rest of the surface lets them through.
        let area = view.input_area();
        if area != input {
            input = area;
            if let Ok(region) = smithay_client_toolkit::compositor::Region::new(&app.compositor_state) {
                if let Some(r) = area {
                    region.add(r.left() as i32, r.top() as i32, r.width().ceil() as i32, r.height().ceil() as i32);
                }
                s.wl_surface().set_input_region(Some(region.wl_region()));
                s.wl_surface().commit();
            }
        }
    }
}

/// Top right of the focused monitor, the whole height (it never resizes
/// while showing, so no stale frame is left behind), no keyboard.
fn open_surface(app: &Application) -> EguiSurfaceState<LayerSurface> {
    let layer = app.layer_shell.create_layer_surface(
        &app.qh,
        app.compositor_state.create_surface(&app.qh),
        Layer::Overlay,
        Some("notifications"),
        None,
    );
    layer.set_anchor(Anchor::TOP | Anchor::RIGHT | Anchor::BOTTOM);
    layer.set_margin(MARGIN_TOP, MARGIN_RIGHT, MARGIN_BOTTOM, 0);
    layer.set_size(toasts::WIDTH as u32, 0);
    layer.set_exclusive_zone(0);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    layer.commit();
    EguiSurfaceState::new(app, layer, toasts::WIDTH as u32, 600)
}
