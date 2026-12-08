//! What the daemon knows: the notifications (history, newest first), which
//! of them are toasts on screen, do-not-disturb and the unread count.
//!
//! Plain data and rules, no D-Bus or drawing: every change returns the
//! D-Bus signals it causes, and the caller sends them, saves the state and
//! wakes the toasts.
//!
//! - Toasts: low 5 s, normal 7 s, or what the app asks; critical ones stay
//!   until closed. Hiding a toast does not close the notification: it stays
//!   in the history with its actions until removed there, cleared, or
//!   closed by its app (the "persistence" capability).
//! - Do not disturb: no toasts except critical ones (alarms); they still go
//!   to the history and count as unread.
//! - Transient notifications skip the history: closed once their toast hides.

use serde::Deserialize;
use serde::Serialize;
use std::path::PathBuf;

pub const HISTORY_LIMIT: usize = 50;
pub const TOAST_LIMIT: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Urgency {
    Low,
    Normal,
    Critical,
}

impl Urgency {
    pub fn from_byte(b: u8) -> Self {
        match b {
            0 => Urgency::Low,
            2 => Urgency::Critical,
            _ => Urgency::Normal,
        }
    }

    /// Milliseconds a toast shows when the app leaves it to the server; 0:
    /// until closed.
    fn default_timeout(self) -> u32 {
        match self {
            Urgency::Low => 5000,
            Urgency::Normal => 7000,
            Urgency::Critical => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub identifier: String,
    pub text: String,
}

/// One notification, as saved and as the bar reads it (same field names as
/// the bar's former NotificationCenter, so its cards show it unchanged).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// The D-Bus id. `key` repeats it: the bar's cards use that name.
    pub id: u32,
    pub key: u32,
    /// Its app can still be told about actions and closing. False after a
    /// daemon restart (that connection is gone).
    pub alive: bool,
    pub app_name: String,
    /// Icon name or absolute path.
    pub app_icon: String,
    /// The notification's own image: absolute path (raw images are saved as
    /// PNG) or icon name; "" if none.
    pub image: String,
    pub summary: String,
    pub body: String,
    pub urgency: Urgency,
    /// Milliseconds the toast shows; 0 = until closed.
    pub timeout: u32,
    pub transient: bool,
    #[serde(default)]
    pub resident: bool,
    pub actions: Vec<Action>,
    /// Arrival, ms since the epoch.
    pub time: u64,
    /// Raised on every update, so a toast showing it starts its time over.
    pub revision: u32,
}

/// A notification as it arrives over D-Bus, already decoded.
#[derive(Clone, Debug, Default)]
pub struct Incoming {
    pub app_name: String,
    pub replaces_id: u32,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<Action>,
    pub urgency: Option<Urgency>,
    /// From the image-path hint, or already saved from image-data.
    pub image: String,
    pub transient: bool,
    pub resident: bool,
    /// From the app: ms; -1 = server default; 0 = never.
    pub expire_timeout: i32,
}

/// Why a notification closed (NotificationClosed's reason).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    Expired = 1,
    Dismissed = 2,
    ClosedByApp = 3,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signal {
    Closed(u32, CloseReason),
    ActionInvoked(u32, String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub dnd: bool,
    pub unread: u32,
    pub next_id: u32,
    /// Newest first; transient ones too (they are not saved).
    #[serde(rename = "history")]
    pub entries: Vec<Entry>,
    /// Ids on screen, newest first.
    #[serde(skip)]
    pub toasts: Vec<u32>,
    /// Where raw images are saved; removed with their entry.
    #[serde(skip)]
    pub images_dir: PathBuf,
}

/// Bodies and names may carry markup (<b>, <a>, entities); shown as text.
/// Only what looks like a tag goes: `<` then a letter, `/` or `!`, closed
/// by `>`. This server does not offer body-markup, so most apps send plain
/// text, where "<3" or "a < b" are words to keep.
pub fn strip_markup(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let starts_tag = c == '<' && chars.get(i + 1).is_some_and(|n| n.is_ascii_alphabetic() || *n == '/' || *n == '!');
        if starts_tag && let Some(end) = chars[i..].iter().position(|&x| x == '>') {
            i += end + 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl Model {
    pub fn new(images_dir: PathBuf) -> Self {
        Model { dnd: false, unread: 0, next_id: 1, entries: Vec::new(), toasts: Vec::new(), images_dir }
    }

    pub fn get(&self, id: u32) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    fn position(&self, id: u32) -> Option<usize> {
        self.entries.iter().position(|e| e.id == id)
    }

    /// The entries the history shows (not the transient ones).
    pub fn history(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| !e.transient)
    }

    fn take_id(&mut self) -> u32 {
        let id = self.next_id.max(1);
        // Ids are u32 and 0 means "none": wrap past it, skipping ids in use.
        let mut next = id;
        loop {
            next = next.checked_add(1).unwrap_or(1);
            if self.get(next).is_none() {
                break;
            }
        }
        self.next_id = next;
        id
    }

    fn entry_from(&self, id: u32, n: &Incoming, previous: Option<&Entry>) -> Entry {
        let urgency = n.urgency.unwrap_or(Urgency::Normal);
        // In ms; 0 stays until closed. The app's own expire_timeout wins:
        // 0 is "never" in the spec, -1 leaves it to us (by urgency).
        let timeout = match (urgency, n.expire_timeout) {
            (Urgency::Critical, _) => 0,
            (_, t) if t >= 0 => t as u32,
            _ => urgency.default_timeout(),
        };
        let app_name = strip_markup(&n.app_name);
        Entry {
            id,
            key: id,
            alive: true,
            app_name: if app_name.trim().is_empty() { "Notification".into() } else { app_name },
            app_icon: n.app_icon.clone(),
            image: n.image.clone(),
            summary: strip_markup(&n.summary),
            body: strip_markup(&n.body),
            urgency,
            timeout,
            transient: n.transient,
            resident: n.resident,
            actions: n.actions.clone(),
            time: previous.map_or_else(now_ms, |p| p.time),
            revision: previous.map_or(0, |p| p.revision + 1),
        }
    }

    /// A new notification, or the replacement of a live one. Returns its id.
    pub fn notify(&mut self, n: Incoming) -> u32 {
        if n.replaces_id != 0
            && let Some(i) = self.position(n.replaces_id)
            && self.entries[i].alive
        {
            let previous = self.entries[i].clone();
            let next = self.entry_from(previous.id, &n, Some(&previous));
            let content = |e: &Entry| (e.summary.clone(), e.body.clone(), e.image.clone(), e.app_icon.clone(), e.actions.clone());
            if content(&previous) != content(&next) {
                if previous.image != next.image {
                    self.forget_image(&previous.image);
                }
                // Updated in place and moved to the top, like a new one.
                self.entries.remove(i);
                self.entries.insert(0, next);
                self.show_toast(previous.id);
            }
            return previous.id;
        }
        let id = self.take_id();
        let entry = self.entry_from(id, &n, None);
        let transient = entry.transient;
        self.entries.insert(0, entry);
        if !transient {
            self.unread += 1;
        }
        self.show_toast(id);
        self.trim();
        id
    }

    fn show_toast(&mut self, id: u32) {
        let Some(entry) = self.get(id) else { return };
        if self.dnd && entry.urgency != Urgency::Critical {
            return;
        }
        self.toasts.retain(|t| *t != id);
        self.toasts.insert(0, id);
        self.toasts.truncate(TOAST_LIMIT);
    }

    /// Its toast is gone (timed out or closed on screen). A transient one
    /// is done then; the others stay in the history.
    pub fn hide_toast(&mut self, id: u32) -> Vec<Signal> {
        self.toasts.retain(|t| *t != id);
        match self.get(id) {
            Some(e) if e.transient => self.remove_entry(id, Some(CloseReason::Expired)),
            _ => Vec::new(),
        }
    }

    /// Removed by the user (history, or a toast closed on screen for good).
    pub fn remove(&mut self, id: u32) -> Vec<Signal> {
        self.remove_entry(id, Some(CloseReason::Dismissed))
    }

    pub fn clear(&mut self) -> Vec<Signal> {
        let ids: Vec<u32> = self.history().map(|e| e.id).collect();
        ids.into_iter().flat_map(|id| self.remove(id)).collect()
    }

    /// CloseNotification from the app: gone everywhere.
    pub fn close_from_app(&mut self, id: u32) -> Vec<Signal> {
        self.remove_entry(id, Some(CloseReason::ClosedByApp))
    }

    /// Runs one of its actions ("default" = a click on it). Without that
    /// action (or once its app is gone) it only hides the toast.
    pub fn invoke(&mut self, id: u32, action: &str) -> Vec<Signal> {
        let Some(entry) = self.get(id) else { return Vec::new() };
        if !entry.alive || !entry.actions.iter().any(|a| a.identifier == action) {
            return self.hide_toast(id);
        }
        let mut signals = vec![Signal::ActionInvoked(id, action.to_owned())];
        // Done with it unless it asked to stay (resident).
        if !entry.resident {
            signals.extend(self.remove_entry(id, Some(CloseReason::Dismissed)));
        }
        signals
    }

    /// The image saved from raw data, once its id was known.
    pub fn set_image(&mut self, id: u32, path: String) {
        let Some(i) = self.position(id) else { return };
        let old = std::mem::replace(&mut self.entries[i].image, path);
        if old != self.entries[i].image {
            self.forget_image(&old);
        }
    }

    #[cfg(test)]
    pub fn has_action(&self, id: u32, action: &str) -> bool {
        self.get(id).is_some_and(|e| e.alive && e.actions.iter().any(|a| a.identifier == action))
    }

    pub fn set_dnd(&mut self, on: bool) {
        self.dnd = on;
        if on {
            let entries = &self.entries;
            self.toasts.retain(|id| entries.iter().any(|e| e.id == *id && e.urgency == Urgency::Critical));
        }
    }

    /// The history was looked at.
    pub fn mark_read(&mut self) {
        self.unread = 0;
    }

    fn remove_entry(&mut self, id: u32, reason: Option<CloseReason>) -> Vec<Signal> {
        self.toasts.retain(|t| *t != id);
        let Some(i) = self.position(id) else { return Vec::new() };
        let entry = self.entries.remove(i);
        self.forget_image(&entry.image);
        self.unread = self.unread.min(self.history().count() as u32);
        match reason {
            Some(reason) if entry.alive => vec![Signal::Closed(id, reason)],
            _ => Vec::new(),
        }
    }

    /// Deletes a raw image this daemon saved (not icons or the app's files).
    fn forget_image(&self, image: &str) {
        if !image.is_empty() && std::path::Path::new(image).starts_with(&self.images_dir) {
            let _ = std::fs::remove_file(image);
        }
    }

    fn trim(&mut self) {
        while self.history().count() > HISTORY_LIMIT {
            let Some(oldest) = self.entries.iter().rev().find(|e| !e.transient).map(|e| e.id) else { break };
            self.remove_entry(oldest, Some(CloseReason::Dismissed));
        }
    }

    /// After a restart: the apps of saved notifications are not connected
    /// to this daemon, so no actions; nothing on screen.
    pub fn restored(mut self, images_dir: PathBuf) -> Self {
        self.images_dir = images_dir;
        self.toasts.clear();
        self.entries.retain(|e| !e.transient);
        self.entries.truncate(HISTORY_LIMIT);
        for e in &mut self.entries {
            e.alive = false;
            e.actions.clear();
            e.key = e.id;
        }
        self.next_id = self.next_id.max(self.entries.iter().map(|e| e.id + 1).max().unwrap_or(1));
        self.unread = self.unread.min(self.entries.len() as u32);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Model {
        Model::new(PathBuf::from("/nonexistent-images"))
    }

    fn n(summary: &str) -> Incoming {
        Incoming { app_name: "test".into(), summary: summary.into(), expire_timeout: -1, ..Default::default() }
    }

    #[test]
    fn new_notifications_go_on_top_as_toasts() {
        let mut m = model();
        let a = m.notify(n("a"));
        let b = m.notify(n("b"));
        assert_eq!(m.toasts, vec![b, a]);
        assert_eq!(m.entries[0].summary, "b");
        assert_eq!(m.unread, 2);
        assert_eq!(m.get(a).unwrap().timeout, 7000);
    }

    #[test]
    fn timeouts_by_urgency_and_app() {
        let mut m = model();
        let low = m.notify(Incoming { urgency: Some(Urgency::Low), ..n("low") });
        let crit = m.notify(Incoming { urgency: Some(Urgency::Critical), expire_timeout: 3000, ..n("crit") });
        let asked = m.notify(Incoming { expire_timeout: 1500, ..n("asked") });
        let never = m.notify(Incoming { expire_timeout: 0, ..n("never") });
        assert_eq!(m.get(low).unwrap().timeout, 5000);
        assert_eq!(m.get(crit).unwrap().timeout, 0);
        assert_eq!(m.get(asked).unwrap().timeout, 1500);
        // 0 is "never" (the spec): it stays until closed.
        assert_eq!(m.get(never).unwrap().timeout, 0);
    }

    #[test]
    fn replacing_updates_in_place_and_only_reshows_on_change() {
        let mut m = model();
        let a = m.notify(n("track 1"));
        m.hide_toast(a);
        assert!(m.toasts.is_empty());
        let same = m.notify(Incoming { replaces_id: a, ..n("track 1") });
        assert_eq!(same, a);
        assert!(m.toasts.is_empty(), "no change: no toast again");
        let again = m.notify(Incoming { replaces_id: a, ..n("track 2") });
        assert_eq!(again, a);
        assert_eq!(m.toasts, vec![a]);
        assert_eq!(m.get(a).unwrap().revision, 1);
        assert_eq!(m.entries.len(), 1);
        // An unknown id to replace: a new notification.
        let other = m.notify(Incoming { replaces_id: 999, ..n("x") });
        assert_ne!(other, 999);
    }

    #[test]
    fn hiding_keeps_it_in_history_unless_transient() {
        let mut m = model();
        let a = m.notify(n("a"));
        let t = m.notify(Incoming { transient: true, ..n("t") });
        assert_eq!(m.unread, 1, "transient ones don't count");
        assert!(m.hide_toast(a).is_empty());
        assert!(m.get(a).is_some());
        assert_eq!(m.hide_toast(t), vec![Signal::Closed(t, CloseReason::Expired)]);
        assert!(m.get(t).is_none());
    }

    #[test]
    fn actions() {
        let mut m = model();
        let actions = vec![Action { identifier: "default".into(), text: "".into() }, Action { identifier: "snooze".into(), text: "Snooze".into() }];
        let a = m.notify(Incoming { actions: actions.clone(), ..n("a") });
        assert!(m.has_action(a, "snooze"));
        assert_eq!(
            m.invoke(a, "snooze"),
            vec![Signal::ActionInvoked(a, "snooze".into()), Signal::Closed(a, CloseReason::Dismissed)]
        );
        assert!(m.get(a).is_none());

        let r = m.notify(Incoming { actions: actions.clone(), resident: true, ..n("resident") });
        assert_eq!(m.invoke(r, "default"), vec![Signal::ActionInvoked(r, "default".into())]);
        assert!(m.get(r).is_some());

        // No such action: just the toast goes.
        let b = m.notify(n("b"));
        assert!(m.invoke(b, "default").is_empty());
        assert!(!m.toasts.contains(&b));
        assert!(m.get(b).is_some());
    }

    #[test]
    fn closing_and_removing_send_the_right_reason() {
        let mut m = model();
        let a = m.notify(n("a"));
        let b = m.notify(n("b"));
        assert_eq!(m.close_from_app(a), vec![Signal::Closed(a, CloseReason::ClosedByApp)]);
        assert_eq!(m.remove(b), vec![Signal::Closed(b, CloseReason::Dismissed)]);
        assert!(m.entries.is_empty() && m.toasts.is_empty());
        assert_eq!(m.unread, 0);
        assert!(m.close_from_app(12345).is_empty());
    }

    #[test]
    fn dnd_only_lets_critical_through() {
        let mut m = model();
        let a = m.notify(n("a"));
        let c = m.notify(Incoming { urgency: Some(Urgency::Critical), ..n("alarm") });
        m.set_dnd(true);
        assert_eq!(m.toasts, vec![c], "normal toasts hide");
        let b = m.notify(n("b"));
        assert!(!m.toasts.contains(&b));
        assert!(m.get(b).is_some(), "still in the history");
        assert_eq!(m.unread, 3);
        let _ = a;
    }

    #[test]
    fn history_and_toasts_are_capped() {
        let mut m = model();
        let first = m.notify(n("first"));
        for i in 0..HISTORY_LIMIT {
            m.notify(n(&format!("n{i}")));
        }
        assert_eq!(m.history().count(), HISTORY_LIMIT);
        assert!(m.get(first).is_none());
        assert_eq!(m.toasts.len(), TOAST_LIMIT);
    }

    #[test]
    fn clear_and_read() {
        let mut m = model();
        m.notify(n("a"));
        m.notify(n("b"));
        m.mark_read();
        assert_eq!(m.unread, 0);
        assert_eq!(m.clear().len(), 2);
        assert!(m.entries.is_empty());
    }

    #[test]
    fn restored_entries_lose_actions_and_ids_go_on() {
        let mut m = model();
        let a = m.notify(Incoming { actions: vec![Action { identifier: "default".into(), text: "".into() }], ..n("a") });
        m.notify(Incoming { transient: true, ..n("t") });
        let json = serde_json::to_string(&m).unwrap();
        let back: Model = serde_json::from_str::<Model>(&json).unwrap().restored(PathBuf::from("/x"));
        assert_eq!(back.entries.len(), 1);
        assert!(!back.entries[0].alive && back.entries[0].actions.is_empty());
        assert!(back.toasts.is_empty());
        assert!(back.next_id > a);
    }

    #[test]
    fn markup_is_dropped() {
        assert_eq!(strip_markup("<b>Hi</b> &amp; <a href=\"x\">bye</a> &lt;3"), "Hi & bye <3");
        // Plain text keeps its < and >.
        assert_eq!(strip_markup("love you <3"), "love you <3");
        assert_eq!(strip_markup("x < 5 and y > 3"), "x < 5 and y > 3");
        assert_eq!(strip_markup("if (a<b) return"), "if (a<b) return");
        assert_eq!(strip_markup("a <b>bold</b> and <i>it</i>"), "a bold and it");
        // An unclosed tag-like start is text too.
        assert_eq!(strip_markup("see <here"), "see <here");
    }

    #[test]
    fn ids_skip_zero_and_ids_in_use() {
        let mut m = model();
        m.next_id = u32::MAX;
        let a = m.notify(n("a"));
        let b = m.notify(n("b"));
        assert_eq!(a, u32::MAX);
        assert_eq!(b, 1);
    }
}
