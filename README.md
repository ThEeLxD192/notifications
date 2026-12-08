# notifications

Notification daemon for Hyprland, apart from the
[bar](https://github.com/ThEeLxD192/bar) (like dunst was). It owns `org.freedesktop.Notifications`, draws the toasts with egui on a
layer-shell surface (shared engine: `../egui-wayland`), and keeps the history.

- Toasts top right of the focused monitor, under the bar; low 5 s, normal 7 s
  (or what the app asks; 0 is until closed), critical until closed. At most
  five at once. The pointer on a toast holds
  them all. Left click: default action (or hide); middle: first other action;
  right or ×: hide. Hidden toasts stay in the history with their actions.
- Do not disturb: only critical toasts (alarms) show; the rest still go to the
  history.
- State: `$XDG_STATE_HOME/notifications/state.json` (history, DND, unread);
  images sent as raw data are saved as PNG in `images/` beside it. The bar
  watches the file for its notification center.

## Commands

    notifctl daemon [--headless]    the server (--headless: no toasts, for tests)
    notifctl dnd on|off|toggle
    notifctl read | clear
    notifctl remove <id> | hide <id>
    notifctl invoke <id> <action>
    notifctl --snapshot file.png    sample toasts drawn off screen

## Install

It uses [egui-wayland](https://github.com/ThEeLxD192/egui-wayland) by path:
clone it next to this folder.

    cargo build --release
    install -Dm755 target/release/notifctl ~/.local/bin/notifctl
    install -m644 extra/notifications.service ~/.config/systemd/user/
    systemctl --user enable --now notifications.service

The service is D-Bus typed and restarts on a crash. Stop any other
notification daemon first (for dunst: `systemctl --user mask dunst.service`).

Units: `~/.config/systemd/user/notifications.service` (Type=dbus) and
`~/.local/share/dbus-1/services/org.freedesktop.Notifications.service`
(D-Bus activation through that unit).

## Testing without touching the running one

    dbus-run-session -- bash -c 'XDG_STATE_HOME=/tmp/x NOTIFCTL_SOCKET=/tmp/x.sock notifctl daemon --headless & sleep 0.5; notify-send hi'

`cargo test` covers the model and the state file.
