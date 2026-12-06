# notifications

Notification daemon for Hyprland, apart from the Quickshell bar (like dunst
was). It owns `org.freedesktop.Notifications`, draws the toasts with egui on a
layer-shell surface (shared engine: `../egui-wayland`), and keeps the history.

- Toasts top right of the focused monitor, under the bar; low 5 s, normal 7 s
  (or what the app asks), critical until closed. The pointer on a toast holds
  them all. Left click: default action (or hide); middle: first other action;
  right or ×: hide. Hidden toasts stay in the history with their actions.
- Do not disturb: only critical toasts (alarms) show; the rest still go to the
  history.
- State: `$XDG_STATE_HOME/notifications/state.json` (history, DND, unread);
  images sent as raw data are saved as PNG in `images/` beside it. The bar
  (`~/.config/quickshell/services/NotificationCenter.qml`) watches the file.

## Commands

    notifctl daemon [--headless]    the server (--headless: no toasts, for tests)
    notifctl dnd on|off|toggle
    notifctl read | clear
    notifctl remove <id> | hide <id>
    notifctl invoke <id> <action>
    notifctl --snapshot file.png    sample toasts drawn off screen

## Install

    cargo build --release
    install -Dm755 target/release/notifctl ~/.local/bin/notifctl
    systemctl --user restart notifications.service

Units: `~/.config/systemd/user/notifications.service` (Type=dbus) and
`~/.local/share/dbus-1/services/org.freedesktop.Notifications.service`
(D-Bus activation through that unit).

## Testing without touching the running one

    dbus-run-session -- bash -c 'XDG_STATE_HOME=/tmp/x NOTIFCTL_SOCKET=/tmp/x.sock notifctl daemon --headless & sleep 0.5; notify-send hi'

`cargo test` covers the model and the state file.
