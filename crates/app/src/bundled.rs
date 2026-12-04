//! The libraries that the AppImage brings for systems that do not have them.
//!
//! winit loads libxkbcommon at run time (`dlopen`), and stops with a panic
//! when it cannot load it. On X11 it also needs libxkbcommon-x11, and a
//! minimal system can be without it (the test of the AppImage catalog runs
//! on such a system). `scripts/package.sh` puts copies in `usr/lib` of the
//! AppImage.
//!
//! The system library always comes first: it matches the keyboard data of
//! the system. DriveCraft loads a copy only when the system has no library
//! of that name. Then the `dlopen` of winit gets the loaded copy, because the
//! loader finds a loaded library by its SONAME.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// The copies in the AppImage, each after the libraries that it needs:
/// the loader then finds the dependencies of a copy among the loaded ones.
pub const LIBRARIES: [&str; 3] = [
    "libxcb-xkb.so.1",
    "libxkbcommon.so.0",
    "libxkbcommon-x11.so.0",
];

/// Loads the copy of each library that the system does not have. Only in
/// an AppImage: other installs get the libraries from the package manager.
pub fn load() {
    if std::env::var_os("APPIMAGE").is_none() {
        return;
    }
    let Some(dir) = dir() else {
        return;
    };
    for name in LIBRARIES {
        let copy = dir.join(name);
        if !copy.is_file() || open(Path::new(name)) {
            continue;
        }
        if !open(&copy) {
            eprintln!("Cannot load {}.", copy.display());
        }
    }
}

/// `usr/lib` of the AppImage, next to `usr/bin` with the binary.
fn dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.parent()?.join("lib"))
}

/// Loads a library by its name (the system search) or by its path, and
/// keeps it loaded until DriveCraft stops.
fn open(library: &Path) -> bool {
    let Ok(name) = CString::new(library.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: the name is a valid C string. The handle is never closed, so
    // the library stays loaded for winit.
    let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    !handle.is_null()
}
