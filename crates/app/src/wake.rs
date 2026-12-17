//! Wakes the UI thread when the engine, the tray, or a dialog has news.
//!
//! While a window exists, a wake repaints it. On Wayland, closing the window
//! destroys it (`tray::hides_window`), and the UI thread then waits in
//! `App::run_without_window`: a wake ends that wait.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use eframe::egui;

#[derive(Default)]
pub struct Wake {
    /// The context of the window, while one exists.
    ctx: Mutex<Option<egui::Context>>,
    /// True after a wake that `wait` did not see yet.
    woken: Mutex<bool>,
    cond: Condvar,
}

impl Wake {
    pub fn new() -> Arc<Wake> {
        Arc::new(Wake::default())
    }

    pub fn wake(&self) {
        if let Some(ctx) = lock(&self.ctx).as_ref() {
            ctx.request_repaint();
        }
        *lock(&self.woken) = true;
        self.cond.notify_all();
    }

    /// A wake for the engine and the dialogs.
    pub fn callback(self: &Arc<Self>) -> Arc<dyn Fn() + Send + Sync> {
        let wake = self.clone();
        Arc::new(move || wake.wake())
    }

    /// Sets the context of a new window, or None when the window is gone.
    pub fn set_window(&self, ctx: Option<egui::Context>) {
        *lock(&self.ctx) = ctx;
    }

    /// Waits for a wake, at most `timeout`.
    pub fn wait(&self, timeout: Duration) {
        let woken = lock(&self.woken);
        let (mut woken, _) = self
            .cond
            .wait_timeout_while(woken, timeout, |w| !*w)
            .unwrap_or_else(|e| e.into_inner());
        *woken = false;
    }
}

/// A panic in another thread must not stop the wakes.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_wake_ends_the_wait() {
        let wake = Wake::new();
        let other = wake.callback();
        let start = Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            other();
        });
        wake.wait(Duration::from_secs(10));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_wake_before_the_wait_counts_once() {
        let wake = Wake::new();
        wake.wake();
        let start = Instant::now();
        wake.wait(Duration::from_secs(10));
        assert!(start.elapsed() < Duration::from_secs(1));
        // The wake is used: the next wait runs to its time limit.
        let start = Instant::now();
        wake.wait(Duration::from_millis(100));
        assert!(start.elapsed() >= Duration::from_millis(100));
    }
}
