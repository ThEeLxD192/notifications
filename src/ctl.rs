//! Control from outside (the bar, scripts), like dunstctl: one command per
//! connection on `$XDG_RUNTIME_DIR/notifications.sock`.
//!
//!   notifctl dnd on|off|toggle   do not disturb
//!   notifctl read                the history was seen (unread = 0)
//!   notifctl clear               empty the history
//!   notifctl remove <id>         one out of the history
//!   notifctl hide <id>           hide its toast (stays in the history)
//!   notifctl invoke <id> <act>   run an action ("default" = a click)

use crate::shared::Shared;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Write;
use std::os::unix::net::UnixListener;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub const USAGE: &str = "usage: notifctl daemon [--headless]      run the notification server
       notifctl dnd on|off|toggle          do not disturb
       notifctl read                       mark the history as read
       notifctl clear                      empty the history
       notifctl remove <id>                remove one from the history
       notifctl hide <id>                  hide its toast
       notifctl invoke <id> <action>       run an action (\"default\" = click)
       notifctl --snapshot <file.png>      draw sample toasts off screen
       notifctl --version                  print the version";

fn socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("NOTIFCTL_SOCKET") {
        return PathBuf::from(path);
    }
    match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()) {
        Some(dir) => dir.join("notifications.sock"),
        None => std::env::temp_dir().join("notifications.sock"),
    }
}

/// Sends one command line; the daemon's answer ("ok" or "error: ...").
pub fn send(args: &[String]) -> Result<String, String> {
    let mut stream = UnixStream::connect(socket_path()).map_err(|e| format!("the notification daemon is not running ({e})"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    writeln!(stream, "{}", args.join("\t")).map_err(|e| e.to_string())?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).map_err(|e| e.to_string())?;
    Ok(reply.trim().to_owned())
}

fn run(shared: &Shared, args: &[&str]) -> Result<(), String> {
    let id = |s: &str| s.parse::<u32>().map_err(|_| format!("not an id: {s}"));
    match args {
        ["dnd", value] => {
            let on = match *value {
                "on" => true,
                "off" => false,
                "toggle" => !shared.read(|m| m.dnd),
                other => return Err(format!("dnd: on, off or toggle, not {other}")),
            };
            shared.change(|m, _| m.set_dnd(on));
        }
        ["read"] => shared.change(|m, _| m.mark_read()),
        ["clear"] => shared.change(|m, s| s.extend(m.clear())),
        ["remove", n] => {
            let n = id(n)?;
            shared.change(|m, s| s.extend(m.remove(n)));
        }
        ["hide", n] => {
            let n = id(n)?;
            shared.change(|m, s| s.extend(m.hide_toast(n)));
        }
        ["invoke", n, action] => {
            let n = id(n)?;
            shared.change(|m, s| s.extend(m.invoke(n, action)));
        }
        _ => return Err("unknown command".into()),
    }
    Ok(())
}

/// Removes the socket when the daemon ends.
pub struct Server {
    path: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn serve(shared: Arc<Shared>) -> std::io::Result<Server> {
    let path = socket_path();
    // Left by a daemon that crashed: nobody answers on it.
    if path.exists() && UnixStream::connect(&path).is_err() {
        std::fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut line = String::new();
            if BufReader::new(&stream).read_line(&mut line).is_err() {
                continue;
            }
            let args: Vec<&str> = line.trim_end_matches('\n').split('\t').collect();
            let reply = match run(&shared, &args) {
                Ok(()) => "ok".to_owned(),
                Err(e) => format!("error: {e}"),
            };
            let _ = writeln!(&stream, "{reply}");
        }
    });
    Ok(Server { path })
}
