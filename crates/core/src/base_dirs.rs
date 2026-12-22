//! The folders of the system that DriveCraft builds its own paths on.
//!
//! The sync tests (`tests/sync`) run the engine in a test folder. `HOME` is
//! not enough for that: on Windows, `dirs` asks the system and does not read
//! the environment, and the Trash of macOS does not follow `HOME`. So a debug
//! build reads `DRIVECRAFT_TEST_HOME`. A release build has no such switch.

use std::path::PathBuf;

/// The variable with the test folder. Only a debug build reads it.
pub const TEST_HOME: &str = "DRIVECRAFT_TEST_HOME";

/// The test folder of this process, or None outside the sync tests.
pub fn test_home() -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        std::env::var_os(TEST_HOME).map(PathBuf::from)
    } else {
        None
    }
}

pub fn home_dir() -> Option<PathBuf> {
    test_home().or_else(dirs::home_dir)
}

pub fn config_dir() -> Option<PathBuf> {
    test_home()
        .map(|home| home.join("config"))
        .or_else(dirs::config_dir)
}

pub fn data_local_dir() -> Option<PathBuf> {
    test_home()
        .map(|home| home.join("data"))
        .or_else(dirs::data_local_dir)
}

pub fn cache_dir() -> Option<PathBuf> {
    test_home()
        .map(|home| home.join("cache"))
        .or_else(dirs::cache_dir)
}

/// The folder that takes the place of the Trash in the sync tests.
pub fn test_trash() -> Option<PathBuf> {
    test_home().map(|home| home.join("Trash"))
}
