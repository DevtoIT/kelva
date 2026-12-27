use std::sync::atomic::Ordering;

use crate::App;

impl App {
    #[kelva::action]
    pub(crate) fn record_ping(&self, delta: u32) {
        self.server_count.fetch_add(delta, Ordering::Relaxed);
    }
}
