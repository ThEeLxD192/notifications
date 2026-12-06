//! The toasts: cards at the top right of the focused monitor, newest on
//! top, drawn like the bar's former ones (widgets/notifications in the
//! Quickshell config).
//!
//! - Each hides after its timeout; the pointer on any toast holds them all,
//!   so the one being read does not move.
//! - They slide in from the right, slide out faster, and the others glide
//!   into place after a short pause (the leaving one is mostly gone by then).
//! - Mouse: left click runs the default action (or hides the toast), middle
//!   click the first other action, right click hides it; the × and the
//!   action buttons too.

use crate::model::Entry;
use crate::model::Urgency;
use crate::shared::Shared;
use egui::Align2;
use egui::Color32;
use egui::FontFamily;
use egui::FontId;
use egui::Pos2;
use egui::Rect;
use egui::Sense;
use egui::StrokeKind;
use egui::pos2;
use egui::text::LayoutJob;
use egui::text::TextFormat;
use egui::text::TextWrapping;
use egui::vec2;
use egui_wayland::icons::Icons;
use egui_wayland::theme;
use egui_wayland::theme::pt;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

pub const WIDTH: f32 = 360.0;
const GAP: f32 = 8.0;
const PADDING: f32 = 12.0;
const ICON: f32 = 40.0;
const RADIUS: f32 = 12.0;
const TEXT_X: f32 = PADDING + ICON + 10.0;
const TEXT_WIDTH: f32 = WIDTH - TEXT_X - PADDING;
const HEADER: f32 = 18.0;
const SPACING: f32 = 3.0;
const BUTTON_HEIGHT: f32 = 22.0;

const APPEAR: Duration = Duration::from_millis(200);
const LEAVE: Duration = Duration::from_millis(120);
const MOVE_PAUSE: Duration = Duration::from_millis(100);
const MOVE: Duration = Duration::from_millis(200);
/// The surface stays a moment after the last toast, for its fade.
const LINGER: Duration = Duration::from_millis(300);

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn ease_in(t: f32) -> f32 {
    t.clamp(0.0, 1.0).powi(3)
}

fn progress(since: Instant, now: Instant, length: Duration) -> f32 {
    now.saturating_duration_since(since).as_secs_f32() / length.as_secs_f32()
}

struct Card {
    /// Last known content: kept while it fades out after closing.
    entry: Entry,
    appeared: Instant,
    leaving: Option<Instant>,
    /// Vertical position, gliding from `y_from` to `y_to` from `y_start`.
    y_from: f32,
    y_to: f32,
    y_start: Instant,
    placed: bool,
    /// When it hides; None while held by the pointer (`remaining` then),
    /// or if it stays until closed.
    deadline: Option<Instant>,
    remaining: Option<Duration>,
}

impl Card {
    fn y(&self, now: Instant) -> f32 {
        if now < self.y_start {
            return self.y_from;
        }
        self.y_from + (self.y_to - self.y_from) * ease_out(progress(self.y_start, now, MOVE))
    }

    fn timeout(&self) -> Option<Duration> {
        (self.entry.timeout > 0).then(|| Duration::from_millis(self.entry.timeout as u64))
    }

    fn start_timer(&mut self, now: Instant, held: bool) {
        let timeout = self.timeout();
        if held {
            self.remaining = timeout;
            self.deadline = None;
        } else {
            self.deadline = timeout.map(|t| now + t);
            self.remaining = None;
        }
    }
}

/// What a click asked for, done after drawing.
enum Command {
    Invoke(u32, String),
    Hide(u32),
}

pub struct Toasts {
    cards: Vec<Card>,
    /// The pointer is on a toast: timers are held.
    held: bool,
    colors: theme::Colors,
    icons: Icons,
    /// Fonts set on the current egui context (a new surface has a new one).
    set_up: bool,
    empty_since: Option<Instant>,
    input: Option<Rect>,
}

impl Toasts {
    pub fn new() -> Self {
        Toasts {
            cards: Vec::new(),
            held: false,
            colors: theme::load(),
            icons: Icons::new(),
            set_up: false,
            empty_since: Some(Instant::now() - LINGER),
            input: None,
        }
    }

    /// Three settled toasts, for `--snapshot`.
    pub fn sample() -> Self {
        let mut view = Self::new();
        let long_ago = Instant::now() - Duration::from_secs(10);
        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        let entry = |id: u32, app: &str, icon: &str, summary: &str, body: &str, urgency: Urgency, actions: &[(&str, &str)], ago_s: u64| Entry {
            id,
            key: id,
            alive: true,
            app_name: app.into(),
            app_icon: icon.into(),
            image: String::new(),
            summary: summary.into(),
            body: body.into(),
            urgency,
            timeout: 0,
            transient: false,
            resident: false,
            actions: actions.iter().map(|(i, t)| crate::model::Action { identifier: (*i).into(), text: (*t).into() }).collect(),
            time: now_ms - ago_s * 1000,
            revision: 0,
        };
        let entries = [
            entry(3, "Alarm", "alarm-clock", "Wake up", "Alarm · 7:30\nMiddle-click: snooze 10 min", Urgency::Critical, &[("snooze", "Snooze 10 min")], 0),
            entry(2, "kitty", "/usr/lib/kitty/logo/kitty.png", "Claude Code", "Claude is waiting for your input", Urgency::Normal, &[("default", "")], 90),
            entry(1, "Firefox", "firefox", "Download finished", "a-very-long-file-name-that-does-not-fit-on-one-line-at-all.tar.gz has been saved to Downloads", Urgency::Low, &[], 3600),
        ];
        for entry in entries {
            view.cards.push(Card {
                entry,
                appeared: long_ago,
                leaving: None,
                y_from: 0.0,
                y_to: 0.0,
                y_start: long_ago,
                placed: false,
                deadline: None,
                remaining: None,
            });
        }
        view.empty_since = None;
        view
    }

    /// Follows the model: new toasts come in, closed ones start leaving,
    /// updated ones start their time over.
    pub fn sync(&mut self, shared: &Shared, now: Instant) {
        let (ids, entries): (Vec<u32>, Vec<Entry>) = shared.read(|m| {
            let entries = m.toasts.iter().filter_map(|id| m.get(*id).cloned()).collect::<Vec<_>>();
            (entries.iter().map(|e| e.id).collect(), entries)
        });
        let mut old = std::mem::take(&mut self.cards);
        // Gone from the model: leaving.
        for card in &mut old {
            if card.leaving.is_none() && !ids.contains(&card.entry.id) {
                card.leaving = Some(now);
                card.deadline = None;
                card.remaining = None;
            }
        }
        let leaving: Vec<(usize, Card)> = {
            let mut list = Vec::new();
            let mut i = 0;
            while i < old.len() {
                if old[i].leaving.is_some() {
                    list.push((i, old.remove(i)));
                } else {
                    i += 1;
                }
            }
            list
        };
        for entry in entries {
            let card = match old.iter().position(|c| c.entry.id == entry.id) {
                Some(i) => {
                    let mut card = old.remove(i);
                    let updated = entry.revision != card.entry.revision;
                    card.entry = entry;
                    if updated {
                        card.start_timer(now, self.held);
                    }
                    card
                }
                None => {
                    let mut card = Card {
                        entry,
                        appeared: now,
                        leaving: None,
                        y_from: 0.0,
                        y_to: 0.0,
                        y_start: now,
                        placed: false,
                        deadline: None,
                        remaining: None,
                    };
                    card.start_timer(now, self.held);
                    card
                }
            };
            self.cards.push(card);
        }
        // Leaving ones stay where they were in the stack until gone.
        for (i, card) in leaving {
            if now.saturating_duration_since(card.leaving.unwrap()) < LEAVE {
                let at = i.min(self.cards.len());
                self.cards.insert(at, card);
            }
        }
        if self.cards.is_empty() {
            self.empty_since.get_or_insert(now);
        } else {
            self.empty_since = None;
        }
    }

    pub fn wants_surface(&self, now: Instant) -> bool {
        match self.empty_since {
            None => true,
            Some(since) => now.saturating_duration_since(since) < LINGER,
        }
    }

    /// A new surface (and egui context): fonts and textures again, and the
    /// colors, in case the wallpaper changed.
    pub fn new_surface(&mut self) {
        self.set_up = false;
        self.icons = Icons::new();
        self.colors = theme::load();
    }

    /// Toasts whose time is up.
    pub fn expired(&mut self, now: Instant) -> Vec<u32> {
        let mut ids = Vec::new();
        for card in &mut self.cards {
            if card.leaving.is_none() && card.deadline.is_some_and(|d| d <= now) {
                card.deadline = None;
                ids.push(card.entry.id);
            }
        }
        ids
    }

    pub fn next_wakeup(&self, now: Instant) -> Option<Duration> {
        let mut next: Option<Instant> = self.cards.iter().filter_map(|c| c.deadline).min();
        if let Some(since) = self.empty_since {
            let end = since + LINGER;
            if end > now {
                next = Some(next.map_or(end, |n| n.min(end)));
            }
        }
        next.map(|t| t.saturating_duration_since(now))
    }

    /// The part of the surface covered by toasts (only it takes clicks).
    pub fn input_area(&self) -> Option<Rect> {
        self.input
    }

    fn hold(&mut self, held: bool, now: Instant) {
        if held == self.held {
            return;
        }
        self.held = held;
        for card in self.cards.iter_mut().filter(|c| c.leaving.is_none()) {
            if held {
                card.remaining = card.deadline.map(|d| d.saturating_duration_since(now));
                card.deadline = None;
            } else if let Some(left) = card.remaining.take() {
                card.deadline = Some(now + left);
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, shared: Option<&Shared>) {
        let ctx = ui.ctx().clone();
        if !self.set_up {
            ctx.set_fonts(theme::fonts());
            self.set_up = true;
        }
        let now = Instant::now();
        let painter = ui.painter().clone();

        // Where each toast goes: stacked, newest on top; leaving ones keep
        // their place and take no room.
        let mut top = 0.0;
        for i in 0..self.cards.len() {
            let height = measure(&painter, &self.cards[i].entry, &self.colors);
            let card = &mut self.cards[i];
            if card.leaving.is_some() {
                continue;
            }
            if !card.placed {
                card.y_from = top;
                card.y_to = top;
                card.y_start = now;
                card.placed = true;
            } else if (card.y_to - top).abs() > 0.5 {
                card.y_from = card.y(now);
                card.y_to = top;
                card.y_start = now + MOVE_PAUSE;
            }
            top += height + GAP;
        }

        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let mut commands = Vec::new();
        let mut area: Option<Rect> = None;
        let mut animating = false;
        let mut over_any = false;
        for i in 0..self.cards.len() {
            let height = measure(&painter, &self.cards[i].entry, &self.colors);
            let card = &self.cards[i];
            let (dx, alpha) = match card.leaving {
                Some(since) => {
                    let t = ease_in(progress(since, now, LEAVE));
                    animating = true;
                    (64.0 * t, 1.0 - t)
                }
                None => {
                    let t = progress(card.appeared, now, APPEAR);
                    if t < 1.0 {
                        animating = true;
                    }
                    let e = ease_out(t);
                    (48.0 * (1.0 - e), e)
                }
            };
            let y = card.y(now);
            if (y - card.y_to).abs() > 0.1 || now < card.y_start {
                animating = true;
            }
            let rect = Rect::from_min_size(pos2(dx, y), vec2(WIDTH, height));
            area = Some(area.map_or(rect, |a| a.union(rect)));
            let hovered = card.leaving.is_none() && pointer.is_some_and(|p| rect.contains(p));
            over_any |= hovered;
            let entry = card.entry.clone();
            self.paint_card(ui, &painter, rect, &entry, alpha, hovered, card.leaving.is_none(), &mut commands);
        }
        self.hold(over_any, now);
        self.input = area.map(|a| Rect::from_min_max(pos2(a.left().max(0.0), a.top()), pos2(WIDTH, a.bottom())));
        if animating {
            ctx.request_repaint();
        }

        if let Some(shared) = shared {
            for command in commands {
                match command {
                    Command::Invoke(id, action) => shared.change(|m, s| s.extend(m.invoke(id, &action))),
                    Command::Hide(id) => shared.change(|m, s| s.extend(m.hide_toast(id))),
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_card(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        rect: Rect,
        entry: &Entry,
        alpha: f32,
        hovered: bool,
        interactive: bool,
        commands: &mut Vec<Command>,
    ) {
        let c = self.colors;
        let fade = |color: Color32| color.gamma_multiply(alpha);
        let urgency = match entry.urgency {
            Urgency::Critical => c.red,
            Urgency::Low => c.blue,
            Urgency::Normal => c.accent,
        };
        painter.rect(rect, RADIUS, fade(c.bg_popup), egui::Stroke::new(1.0, fade(urgency)), StrokeKind::Inside);

        // Clicks on the card itself first: the buttons drawn later are on top.
        let id = ui.scope_id().with(("toast", entry.id));
        if interactive {
            let response = ui.interact(rect, id, Sense::click());
            if response.clicked() {
                if entry.actions.iter().any(|a| a.identifier == "default") {
                    commands.push(Command::Invoke(entry.id, "default".into()));
                } else {
                    commands.push(Command::Hide(entry.id));
                }
            } else if response.middle_clicked() {
                if let Some(first) = entry.actions.iter().find(|a| a.identifier != "default") {
                    commands.push(Command::Invoke(entry.id, first.identifier.clone()));
                }
            } else if response.secondary_clicked() {
                commands.push(Command::Hide(entry.id));
            }
        }

        let layout = Layout::new(painter, entry, &c, alpha);
        let content_top = rect.top() + PADDING;
        let content_height = layout.height.max(ICON);

        // Icon or image, centered on the text beside it; a bell without one.
        let icon_rect = Rect::from_min_size(pos2(rect.left() + PADDING, content_top + (content_height - ICON) / 2.0), vec2(ICON, ICON));
        let source = if entry.image.is_empty() { &entry.app_icon } else { &entry.image };
        let texture = (!source.is_empty()).then(|| self.icons.get(ui.ctx(), source)).flatten();
        match texture {
            Some(texture) => {
                painter.image(texture.id(), icon_rect, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), fade(Color32::WHITE));
            }
            None => {
                let glyph = if entry.urgency == Urgency::Critical { "󰀦" } else { "󰂚" };
                painter.text(icon_rect.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(pt(18.0)), fade(urgency));
            }
        }

        // Header: app, time, and × on hover.
        let x = rect.left() + TEXT_X;
        let mut y = content_top + (content_height - layout.height) / 2.0;
        let close = Rect::from_min_size(pos2(rect.right() - PADDING - 18.0, y), vec2(18.0, 18.0));
        let time = painter.text(pos2(close.left() - 6.0, y + HEADER / 2.0), Align2::RIGHT_CENTER, relative_time(entry.time), FontId::proportional(pt(7.0)), fade(c.disabled));
        let app = one_line(painter, &entry.app_name, bold(pt(8.0)), fade(c.pink), time.left() - 6.0 - x);
        painter.galley(pos2(x, y + (HEADER - app.size().y) / 2.0), app, fade(c.pink));
        if interactive && hovered {
            let response = ui.interact(close, id.with("close"), Sense::click());
            let color = if response.hovered() { c.red } else { c.disabled };
            painter.text(close.center(), Align2::CENTER_CENTER, "󰅖", FontId::proportional(pt(8.0)), fade(color));
            if response.clicked() {
                commands.push(Command::Hide(entry.id));
            }
        }
        y += HEADER;

        if let Some(summary) = layout.summary {
            y += SPACING;
            let h = summary.size().y;
            painter.galley(pos2(x, y), summary, fade(c.text));
            y += h;
        }
        if let Some(body) = layout.body {
            y += SPACING;
            let h = body.size().y;
            painter.galley(pos2(x, y), body, fade(c.muted));
            y += h;
        }

        // Action buttons ("default" is the click on the card).
        if !layout.buttons.is_empty() {
            y += SPACING + 4.0;
            for (action, galley, at) in layout.buttons {
                let button = Rect::from_min_size(pos2(x, y) + at, vec2(galley.size().x + 16.0, BUTTON_HEIGHT));
                let mut hot = false;
                if interactive {
                    let response = ui.interact(button, id.with(("action", &action)), Sense::click());
                    hot = response.hovered();
                    if response.clicked() {
                        commands.push(Command::Invoke(entry.id, action.clone()));
                    }
                }
                painter.rect_filled(button, 4.0, fade(if hot { c.accent_fill } else { c.hover }));
                let color = fade(if hot { c.on_accent } else { c.text });
                painter.galley(button.center() - galley.size() / 2.0, galley, color);
            }
        }
    }
}

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(theme::BOLD.into()))
}

fn wrapped(painter: &egui::Painter, text: &str, font: FontId, color: Color32, width: f32, rows: usize) -> Arc<egui::Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, color));
    job.wrap = TextWrapping { max_width: width.max(10.0), max_rows: rows, break_anywhere: false, overflow_character: Some('…') };
    painter.layout_job(job)
}

fn one_line(painter: &egui::Painter, text: &str, font: FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, color));
    job.wrap = TextWrapping { max_width: width.max(10.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    painter.layout_job(job)
}

/// The text of a card laid out, and how tall it is.
struct Layout {
    summary: Option<Arc<egui::Galley>>,
    body: Option<Arc<egui::Galley>>,
    /// (identifier, label, offset from the first button) in rows.
    buttons: Vec<(String, Arc<egui::Galley>, egui::Vec2)>,
    height: f32,
}

impl Layout {
    fn new(painter: &egui::Painter, entry: &Entry, c: &theme::Colors, alpha: f32) -> Self {
        let summary = (!entry.summary.is_empty()).then(|| wrapped(painter, &entry.summary, bold(pt(9.0)), c.text.gamma_multiply(alpha), TEXT_WIDTH, 2));
        let body = (!entry.body.is_empty()).then(|| wrapped(painter, &entry.body, FontId::proportional(pt(8.0)), c.muted.gamma_multiply(alpha), TEXT_WIDTH, 4));
        let mut buttons = Vec::new();
        let (mut bx, mut by) = (0.0, 0.0);
        for action in entry.actions.iter().filter(|a| a.identifier != "default" && !a.text.is_empty()) {
            let galley = one_line(painter, &action.text, bold(pt(8.0)), c.text, TEXT_WIDTH - 16.0);
            let w = galley.size().x + 16.0;
            if bx > 0.0 && bx + w > TEXT_WIDTH {
                bx = 0.0;
                by += BUTTON_HEIGHT + 6.0;
            }
            buttons.push((action.identifier.clone(), galley, vec2(bx, by)));
            bx += w + 6.0;
        }
        let mut height = HEADER;
        if let Some(s) = &summary {
            height += SPACING + s.size().y;
        }
        if let Some(b) = &body {
            height += SPACING + b.size().y;
        }
        if !buttons.is_empty() {
            height += SPACING + 4.0 + by + BUTTON_HEIGHT;
        }
        Layout { summary, body, buttons, height }
    }
}

fn measure(painter: &egui::Painter, entry: &Entry, c: &theme::Colors) -> f32 {
    Layout::new(painter, entry, c, 1.0).height.max(ICON) + 2.0 * PADDING
}

fn relative_time(time: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let seconds = now.saturating_sub(time) / 1000;
    match seconds {
        0..60 => "now".into(),
        60..3600 => format!("{} min", seconds / 60),
        3600..86400 => format!("{} h", seconds / 3600),
        _ => format!("{} d", seconds / 86400),
    }
}
