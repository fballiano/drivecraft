//! The rclone binary that DriveCraft bundles. The build script downloads a
//! fixed release and verifies it. The app and the sync tests of the core get
//! the same binary from here.

use std::path::PathBuf;

/// The binary on the computer that built this crate. A release package has a
/// copy of it next to the DriveCraft binary.
pub fn path() -> PathBuf {
    PathBuf::from(env!("DRIVECRAFT_BUILD_RCLONE"))
}
