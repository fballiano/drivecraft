//! The DriveCraft core. It controls rclone and contains all sync logic.
//! It has no UI code, so other front ends can use it too.

pub mod base_dirs;
pub mod conflicts;
pub mod engine;
pub mod flatpak;
pub mod google;
pub mod handover;
pub mod i18n;
pub mod icloud;
pub mod kdrive;
pub mod koofr;
pub mod listings;
pub mod nextcloud;
pub mod ondemand;
pub mod onedrive;
pub mod other_clients;
pub mod pixeldrain;
pub mod providers;
pub mod rclone;
pub mod reconcile;
pub mod s3;
pub mod settings;
pub mod sftp;
pub mod signin;
pub mod smb;
pub mod snapshot;
pub mod update;

pub use engine::{Command, DownloadProgress, EngineHandle, Event, Notify, Prefs, Transfer, spawn};
pub use providers::{
    Field, PROVIDERS, Provider, SignIn, Step, available_providers, provider, provider_label,
};
pub use settings::{Account, KeepState, MAX_SPEED_LIMIT_KIB, Settings};
pub use signin::SignInStep;
pub use snapshot::{ChangeKind, FileChange};
