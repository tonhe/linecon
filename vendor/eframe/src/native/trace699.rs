//! Temporary (#699), not for merging: writes down who sets a window's full screen setting
//! and style mask, from before the first window is made, and each time the setting reads
//! differently when `AppKit` asks about the full screen button.
#![allow(unsafe_code, clippy::undocumented_unsafe_blocks, clippy::unwrap_used)]

use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{class, msg_send, sel};
use std::collections::HashMap;
use std::io::Write as _;
use std::sync::{Mutex, OnceLock};

type SetFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, usize);
type AskFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> Bool;

static SET_BEHAVIOR: OnceLock<SetFn> = OnceLock::new();
static SET_MASK: OnceLock<SetFn> = OnceLock::new();
static ASK: OnceLock<AskFn> = OnceLock::new();
static LAST: Mutex<Option<HashMap<usize, (usize, usize)>>> = Mutex::new(None);

pub(crate) fn log(line: &str) {
    let Ok(path) = std::env::var("LINECON_699_LOG") else {
        return;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(format!("{now:.3} pid={} {line}\n", std::process::id()).as_bytes());
    }
}

/// The callers, names only, without this file's own frames.
fn stack() -> String {
    let trace = std::backtrace::Backtrace::force_capture().to_string();
    trace
        .lines()
        .map(str::trim)
        .filter(|l| l.split_once(": ").is_some_and(|(n, _)| n.parse::<u32>().is_ok()))
        .filter(|l| !l.contains("backtrace") && !l.contains("trace699"))
        .take(14)
        .map(|l| format!("\n      {l}"))
        .collect()
}

/// (collectionBehavior, styleMask)
pub(crate) unsafe fn values(window: *mut AnyObject) -> (usize, usize) {
    unsafe {
        let behavior: usize = msg_send![window, collectionBehavior];
        let mask: usize = msg_send![window, styleMask];
        (behavior, mask)
    }
}

unsafe fn name(window: *mut AnyObject) -> String {
    unsafe { (*window).class() }.name().to_string_lossy().into_owned()
}

unsafe extern "C-unwind" fn set_behavior(this: *mut AnyObject, cmd: Sel, value: usize) {
    unsafe {
        let (before, mask) = values(this);
        SET_BEHAVIOR.get().unwrap()(this, cmd, value);
        let (after, _) = values(this);
        log(&format!(
            "setCollectionBehavior window={this:p} class={} value={value:#x} before={before:#x} after={after:#x} mask={mask:#x}{}",
            name(this),
            stack()
        ));
    }
}

unsafe extern "C-unwind" fn set_mask(this: *mut AnyObject, cmd: Sel, value: usize) {
    unsafe {
        let (behavior, before) = values(this);
        SET_MASK.get().unwrap()(this, cmd, value);
        let (behavior_after, after) = values(this);
        log(&format!(
            "setStyleMask window={this:p} class={} value={value:#x} before={before:#x} after={after:#x} behavior={behavior:#x} behavior_after={behavior_after:#x}{}",
            name(this),
            stack()
        ));
    }
}

unsafe extern "C-unwind" fn ask(this: *mut AnyObject, cmd: Sel) -> Bool {
    unsafe {
        let now = values(this);
        let old = LAST.lock().ok().and_then(|mut l| {
            l.get_or_insert_with(HashMap::new).insert(this as usize, now)
        });
        if old != Some(now) {
            log(&format!(
                "asked about the button window={this:p} class={} behavior={:#x} mask={:#x} last={old:x?}{}",
                name(this),
                now.0,
                now.1,
                stack()
            ));
        }
        ASK.get().unwrap()(this, cmd)
    }
}

pub(crate) fn install() {
    unsafe {
        let window: &AnyClass = class!(NSWindow);
        let swap = |selector: Sel, new: Imp, keep: &dyn Fn(Imp)| {
            if let Some(method) = window.instance_method(selector) {
                // The old one is kept before the new one can be called.
                keep(method.implementation());
                method.set_implementation(new);
                log(&format!("watching {selector:?}"));
            } else {
                log(&format!("no method {selector:?}"));
            }
        };
        swap(
            sel!(setCollectionBehavior:),
            std::mem::transmute::<SetFn, Imp>(set_behavior),
            &|old| drop(SET_BEHAVIOR.set(std::mem::transmute::<Imp, SetFn>(old))),
        );
        swap(
            sel!(setStyleMask:),
            std::mem::transmute::<SetFn, Imp>(set_mask),
            &|old| drop(SET_MASK.set(std::mem::transmute::<Imp, SetFn>(old))),
        );
        swap(
            sel!(showsFullScreenButton),
            std::mem::transmute::<AskFn, Imp>(ask),
            &|old| drop(ASK.set(std::mem::transmute::<Imp, AskFn>(old))),
        );
    }
}
