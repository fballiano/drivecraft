//! macOS: the placeholders that the user opens in Finder (`ondemand`).
//!
//! macOS does not give an opened file as an argument. It sends the Apple
//! Event "open documents" (`aevt`/`odoc`) to the app, also when the app runs
//! already. winit does not handle it, so DriveCraft installs its own handler
//! in `NSAppleEventManager`. AppKit installs its default handlers during the
//! launch, so DriveCraft installs its handler when the notification
//! `NSApplicationWillFinishLaunchingNotification` comes: after AppKit, and
//! before the first event. The observer is registered before the event loop.
//! Tested with winit 0.30.13: the files of a launch come before
//! `applicationDidFinishLaunching`, so `App::new` sees them.
//!
//! The same object is the Services provider of the app: the items "DriveCraft:
//! Keep Only Online" and "DriveCraft: Download" in the right-click
//! menu of Finder (`NSServices` in `Info.plist`, `scripts/package.sh`). A
//! Service is only a menu item: macOS runs DriveCraft when the user clicks
//! it, and it adds no process in the background.

use std::cell::OnceCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Mutex;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{MainThreadMarker, MainThreadOnly, class, define_class, msg_send, sel};
use objc2_foundation::NSURL;

use crate::instance::FileAction;

/// The files that macOS gave DriveCraft, with their actions, until `take`.
static OPENED: Mutex<Vec<(FileAction, PathBuf)>> = Mutex::new(Vec::new());

thread_local! {
    /// The handler, on the main thread. It lives as long as the app.
    static HANDLER: OnceCell<Retained<Handler>> = const { OnceCell::new() };
    /// What the About item of the application menu does (`on_about`).
    static ON_ABOUT: OnceCell<Box<dyn Fn()>> = const { OnceCell::new() };
}

fn add(action: FileAction, files: Vec<PathBuf>) {
    if let Ok(mut opened) = OPENED.lock() {
        opened.extend(files.into_iter().map(|f| (action, f)));
    }
}

fn code(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "DriveCraftOpenDocuments"]
    struct Handler;

    impl Handler {
        #[unsafe(method(willFinishLaunching:))]
        fn will_finish_launching(&self, _notification: *mut AnyObject) {
            unsafe {
                let manager: *mut AnyObject =
                    msg_send![class!(NSAppleEventManager), sharedAppleEventManager];
                let _: () = msg_send![
                    manager,
                    setEventHandler: self,
                    andSelector: sel!(handleOpen:withReply:),
                    forEventClass: code(b"aevt"),
                    andEventID: code(b"odoc")
                ];
                let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
                let _: () = msg_send![app, setServicesProvider: self];
            }
        }

        #[unsafe(method(handleOpen:withReply:))]
        fn handle_open(&self, event: *mut AnyObject, _reply: *mut AnyObject) {
            add(FileAction::Open, unsafe { files_of(event) });
        }

        /// The Service "DriveCraft: Keep Only Online" (`NSMessage` freeUp).
        #[unsafe(method(freeUp:userData:error:))]
        fn free_up(
            &self,
            pasteboard: *mut AnyObject,
            _data: *mut AnyObject,
            _error: *mut *mut AnyObject,
        ) {
            add(FileAction::FreeUp, unsafe { files_of_pasteboard(pasteboard) });
        }

        /// The Service "DriveCraft: Download" (`NSMessage` download).
        #[unsafe(method(download:userData:error:))]
        fn download(
            &self,
            pasteboard: *mut AnyObject,
            _data: *mut AnyObject,
            _error: *mut *mut AnyObject,
        ) {
            add(FileAction::Download, unsafe { files_of_pasteboard(pasteboard) });
        }

        /// The About item of the application menu (`on_about`).
        #[unsafe(method(showAbout:))]
        fn show_about(&self, _sender: *mut AnyObject) {
            ON_ABOUT.with(|f| {
                if let Some(f) = f.get() {
                    f();
                }
            });
        }
    }
);

/// The files of an "open documents" event: its direct object is a list of
/// file URLs (`furl`).
unsafe fn files_of(event: *mut AnyObject) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if event.is_null() {
        return out;
    }
    unsafe {
        let list: *mut AnyObject = msg_send![event, paramDescriptorForKeyword: code(b"----")];
        if list.is_null() {
            return out;
        }
        let count: isize = msg_send![list, numberOfItems];
        for i in 1..=count {
            let item: *mut AnyObject = msg_send![list, descriptorAtIndex: i];
            if item.is_null() {
                continue;
            }
            let url: *mut AnyObject = msg_send![item, coerceToDescriptorType: code(b"furl")];
            if url.is_null() {
                continue;
            }
            let data: *mut AnyObject = msg_send![url, data];
            if data.is_null() {
                continue;
            }
            let len: usize = msg_send![data, length];
            let bytes: *const c_void = msg_send![data, bytes];
            if bytes.is_null() {
                continue;
            }
            let url = std::slice::from_raw_parts(bytes.cast::<u8>(), len);
            if let Some(path) = path_of_file_url(url) {
                out.push(path);
            }
        }
    }
    out
}

/// The path of a `file://` URL, with its percent escapes decoded.
fn path_of_file_url(url: &[u8]) -> Option<PathBuf> {
    let rest = url.strip_prefix(b"file://")?;
    // The host part is empty or "localhost".
    let rest = rest.strip_prefix(b"localhost").unwrap_or(rest);
    let mut bytes = Vec::with_capacity(rest.len());
    let mut i = 0;
    while i < rest.len() {
        if rest[i] == b'%' {
            // Two hex digits must follow.
            let hex = std::str::from_utf8(rest.get(i + 1..i + 3)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            bytes.push(rest[i]);
            i += 1;
        }
    }
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

/// The file URLs of a Services pasteboard, as paths.
unsafe fn files_of_pasteboard(pasteboard: *mut AnyObject) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if pasteboard.is_null() {
        return out;
    }
    unsafe {
        // A class is an object: `arrayWithObject:` takes it as one.
        let url_class = class!(NSURL) as *const objc2::runtime::AnyClass as *const AnyObject;
        let classes: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: url_class];
        let none: *mut AnyObject = std::ptr::null_mut();
        let urls: *mut AnyObject =
            msg_send![pasteboard, readObjectsForClasses: classes, options: none];
        if urls.is_null() {
            return out;
        }
        let count: usize = msg_send![urls, count];
        for i in 0..count {
            let url: *mut AnyObject = msg_send![urls, objectAtIndex: i];
            let url = &*(url as *const NSURL);
            if url.isFileURL()
                && let Some(path) = url.path()
            {
                out.push(PathBuf::from(path.to_string()));
            }
        }
    }
    out
}

/// Registers the handler. Call it on the main thread before the event loop.
pub fn install() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let handler: Retained<Handler> = unsafe { msg_send![Handler::alloc(mtm), init] };
    unsafe {
        let center: *mut AnyObject = msg_send![class!(NSNotificationCenter), defaultCenter];
        let none: *mut AnyObject = std::ptr::null_mut();
        let _: () = msg_send![
            center,
            addObserver: &*handler,
            selector: sel!(willFinishLaunching:),
            name: objc2_app_kit::NSApplicationWillFinishLaunchingNotification,
            object: none
        ];
    }
    // The handler lives as long as the app.
    HANDLER.with(|h| {
        let _ = h.set(handler);
    });
}

/// Makes the About item of the application menu call `f`. winit makes that
/// menu at the end of the launch, and its item opens the standard panel of
/// macOS. Call it on the main thread, after the launch.
pub fn on_about(f: impl Fn() + 'static) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    ON_ABOUT.with(|about| {
        let _ = about.set(Box::new(f));
    });
    HANDLER.with(|handler| {
        let Some(handler) = handler.get() else {
            return;
        };
        // SAFETY: on the main thread. Each menu is checked for nil, and each
        // index is in its menu. A menu item does not retain its target, but
        // the handler lives as long as the app.
        unsafe {
            let none: *mut AnyObject = std::ptr::null_mut();
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let bar: *mut AnyObject = msg_send![app, mainMenu];
            if bar.is_null() {
                return;
            }
            let count: isize = msg_send![bar, numberOfItems];
            if count == 0 {
                return;
            }
            let first: *mut AnyObject = msg_send![bar, itemAtIndex: 0isize];
            let menu: *mut AnyObject = msg_send![first, submenu];
            if menu.is_null() {
                return;
            }
            let index: isize = msg_send![
                menu,
                indexOfItemWithTarget: none,
                andAction: sel!(orderFrontStandardAboutPanel:)
            ];
            if index < 0 {
                return;
            }
            let item: *mut AnyObject = msg_send![menu, itemAtIndex: index];
            let _: () = msg_send![item, setTarget: &**handler];
            let _: () = msg_send![item, setAction: sel!(showAbout:)];
        }
    });
}

/// Hides DriveCraft, so macOS gives the focus back to the app before it
/// (Finder after a double-click on a placeholder). Only for a hidden window:
/// `hide:` hides all windows of the app.
pub fn give_focus_back() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    // SAFETY: on the main thread; `hide:` takes a sender, which may be nil.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, hide: std::ptr::null_mut::<AnyObject>()];
    }
}

/// True when macOS gave files that DriveCraft did not take yet.
pub fn pending() -> bool {
    OPENED.lock().is_ok_and(|opened| !opened.is_empty())
}

/// The files that macOS gave DriveCraft since the last call.
pub fn take() -> Vec<(FileAction, PathBuf)> {
    OPENED
        .lock()
        .map(|mut opened| std::mem::take(&mut *opened))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_become_paths() {
        assert_eq!(
            path_of_file_url(
                b"file:///Users/me/DriveCraft/Photos%202019/beach%20e%CC%80.jpg.drivecraft"
            ),
            Some(PathBuf::from(
                "/Users/me/DriveCraft/Photos 2019/beach e\u{300}.jpg.drivecraft"
            ))
        );
        assert_eq!(
            path_of_file_url(b"file://localhost/tmp/a.drivecraft"),
            Some(PathBuf::from("/tmp/a.drivecraft"))
        );
        assert_eq!(path_of_file_url(b"https://example.com/a"), None);
        assert_eq!(path_of_file_url(b"file:///a%2"), None);
    }
}
