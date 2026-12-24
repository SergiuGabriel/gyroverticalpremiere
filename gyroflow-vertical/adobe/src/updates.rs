//! afterwedd: a button that updates the plugin from inside the host, see `../updates/upd.h`. macOS only.
//!
//! Where the updates come from is given when the plugin is built: `GYROFLOW_UPDATES="<id> <url> <public key>"` and
//! `GYROFLOW_VERSION="3.3"`. Built without them there's no button, and nothing is looked for.

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::{ c_char, CStr, CString };

    unsafe extern "C" {
        fn upd_start(id: *const c_char, name: *const c_char, version: *const c_char, url: *const c_char, key: *const c_char);
        fn upd_label() -> *const c_char;
        fn upd_click();
    }

    fn feed() -> Option<[&'static str; 4]> {
        let mut x = option_env!("GYROFLOW_UPDATES")?.split_ascii_whitespace();
        Some([x.next()?, option_env!("GYROFLOW_VERSION")?, x.next()?, x.next()?])
    }

    pub fn start() {
        let Some(feed) = feed() else { return };
        let [id, version, url, key] = feed.map(|x| CString::new(x).unwrap_or_default());
        // It copies them
        unsafe { upd_start(id.as_ptr(), c"Gyroflow".as_ptr(), version.as_ptr(), url.as_ptr(), key.as_ptr()) }
    }
    /// The label of the button, `None` when there are no updates to look for
    pub fn label() -> Option<&'static str> {
        feed()?;
        unsafe { CStr::from_ptr(upd_label()) }.to_str().ok()
    }
    pub fn click() {
        if feed().is_some() { unsafe { upd_click() } }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn start() { }
    pub fn label() -> Option<&'static str> { None }
    pub fn click() { }
}

pub use imp::*;
