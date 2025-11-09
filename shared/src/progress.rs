use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::collections::VecDeque;

const MAX_LOG_LINES: usize = 512;

static LOG_BUFFER: Lazy<Mutex<VecDeque<String>>> =
    Lazy::new(|| Mutex::new(VecDeque::with_capacity(MAX_LOG_LINES)));

/// Push a progress/log message into the global buffer that UI systems can read.
pub fn push(message: impl Into<String>) {
    let mut buffer = LOG_BUFFER.lock();
    if buffer.len() == MAX_LOG_LINES {
        buffer.pop_front();
    }
    buffer.push_back(message.into());
}

/// Drain all currently buffered messages.
pub fn drain() -> Vec<String> {
    let mut buffer = LOG_BUFFER.lock();
    buffer.drain(..).collect()
}
