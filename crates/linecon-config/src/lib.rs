//! The session tree: folders carry settings, children inherit them, and every
//! resolved value knows where it came from so the UI can show it.

pub mod import;
mod model;
mod paths;
mod resolve;
#[cfg(target_os = "linux")]
mod secret_service;
pub mod secrets;
pub mod securecrt_crypto;
mod store;
pub mod system_tool;

pub use model::*;
pub use paths::{
    note_seen, note_unseen, winget_copy, winget_note, ConfigLocation, Mode, NO_USER_FOLDER,
    PORTABLE_MARKER,
};
pub use resolve::{
    Inherited, Resolved, Source, DEFAULT_LOG_LINE_PREFIX, DEFAULT_LOG_NAME,
    DEFAULT_TELNET_PASSWORD_PROMPTS, DEFAULT_TELNET_USER_PROMPTS, FONT_SIZE_RANGE, KEEPALIVE_RANGE,
    PASTE_DELAY_RANGE, SCROLLBACK_RANGE, TELNET_LOGIN_TIMEOUT_RANGE,
};
pub use store::{encode, load, save, write, StoreError};
