//! The model, shared by the D-Bus thread, the control socket and the toasts.
//! Every change goes through `change`: it saves the state (the bar watches
//! the file), queues the D-Bus signals it caused and wakes the toasts.

use crate::model::Model;
use crate::model::Signal;
use crate::store;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::mpsc::Sender;

/// What wakes the main loop.
pub enum LoopEvent {
    Wayland(egui_wayland::DispatchToken),
    /// The model changed.
    Changed,
}

pub struct Shared {
    model: Mutex<Model>,
    pub dir: PathBuf,
    wake: Sender<LoopEvent>,
    /// Signals go out from their own thread: emitting from inside a D-Bus
    /// method call would block the connection on itself.
    signals: Sender<Signal>,
}

impl Shared {
    pub fn new(model: Model, dir: PathBuf, wake: Sender<LoopEvent>, signals: Sender<Signal>) -> Self {
        Shared { model: Mutex::new(model), dir, wake, signals }
    }

    /// Runs `f` on the model, then saves, sends its signals and wakes the
    /// toasts.
    pub fn change<R>(&self, f: impl FnOnce(&mut Model, &mut Vec<Signal>) -> R) -> R {
        let mut signals = Vec::new();
        let result = {
            let mut model = self.model.lock().unwrap();
            let result = f(&mut model, &mut signals);
            store::save(&self.dir, &model);
            result
        };
        for signal in signals {
            let _ = self.signals.send(signal);
        }
        let _ = self.wake.send(LoopEvent::Changed);
        result
    }

    /// Reads the model without changing it.
    pub fn read<R>(&self, f: impl FnOnce(&Model) -> R) -> R {
        f(&self.model.lock().unwrap())
    }
}
