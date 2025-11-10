use once_cell::sync::OnceCell;
use parking_lot::Mutex;

static PROMPT: OnceCell<Mutex<Option<String>>> = OnceCell::new();

fn prompt_slot() -> &'static Mutex<Option<String>> {
    PROMPT.get_or_init(|| Mutex::new(None))
}

pub fn request_login_prompt(message: impl Into<String>) {
    let mut slot = prompt_slot().lock();
    *slot = Some(message.into());
}

pub fn take_login_prompt() -> Option<String> {
    let mut slot = prompt_slot().lock();
    slot.take()
}
