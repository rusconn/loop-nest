//! The snackbar notice: one message at a time, auto-hiding
//! unless hovered.

use std::{cell::Cell, rc::Rc, time::Duration};

use slint::{ComponentHandle, Timer, TimerMode};

use crate::AppWindow;

/// Transient notices (the snackbar above the player): a new
/// message replaces the visible one and restarts its timer.
/// While the pointer hovers over the notice the timer pauses,
/// so the text can be read at leisure; leaving restarts the
/// full interval.
pub(crate) struct Notifier {
    timer: Timer,
    hovered: Cell<bool>,
}

impl Notifier {
    pub(crate) fn new() -> Rc<Self> {
        Rc::new(Self {
            timer: Timer::default(),
            hovered: Cell::new(false),
        })
    }

    pub(crate) fn show(&self, window: &AppWindow, text: &str) {
        window.set_notice(text.into());
        window.set_notice_visible(true);
        if self.hovered.get() {
            self.timer.stop();
        } else {
            self.arm(window);
        }
    }

    pub(crate) fn set_hovered(&self, window: &AppWindow, hovered: bool) {
        self.hovered.set(hovered);
        if hovered {
            self.timer.stop();
        } else if window.get_notice_visible() {
            self.arm(window);
        }
    }

    fn arm(&self, window: &AppWindow) {
        let weak = window.as_weak();
        self.timer
            .start(TimerMode::SingleShot, Duration::from_secs(5), move || {
                if let Some(window) = weak.upgrade() {
                    window.set_notice_visible(false);
                }
            });
    }

    pub(crate) fn dismiss(&self, window: &AppWindow) {
        self.timer.stop();
        window.set_notice_visible(false);
    }
}

/// Reports the files a finished registration could not load,
/// if any. Added-track counts are not reported: the list
/// itself shows them. (File names and reasons are future
/// work.)
pub(crate) fn show_skipped(window: &AppWindow, notifier: &Rc<Notifier>, count: usize) {
    if count > 0 {
        let noun = if count == 1 { "file" } else { "files" };
        notifier.show(window, &format!("{count} {noun} could not be loaded"));
    }
}
