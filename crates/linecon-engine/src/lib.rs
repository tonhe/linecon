//! Event-driven sessions on top of PuTTY.
//!
//! PuTTY keeps global state, so one thread owns all of it and every session
//! runs there. [`Session`] handles talk to that thread through a command queue
//! and receive [`Event`]s on a channel.

pub mod algorithms;
pub mod certs;
mod engine;
pub mod hostkeys;
mod key_lookup;
mod key_read;
mod key_save;
mod lookup;
pub mod negotiation;
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub mod own_servers;
#[cfg(all(test, not(feature = "test-hooks")))]
compile_error!("tests need the test-hooks feature, which keeps them off other machines");
pub mod private_files;
pub mod relay;
pub mod settings;
pub mod sftp;
#[cfg(all(test, unix))]
#[path = "../tests/common/pipe.rs"]
mod test_pipe;
pub mod tls;

pub use linecon_putty_sys::{PUTTY_COMMIT, VERSION};

pub use engine::{
    agent_limits_for_test, convert_key, key_format, key_read_limit_for_test, key_reads_held,
    random_pool_live, set_hostkey_store, stall_for_test, Event, HostKeyPrompt, HostKeyVerdict,
    KeyConvertError, KeyFormat, OpenError, Prompt, PromptField, RecvError, Session, Special,
};
