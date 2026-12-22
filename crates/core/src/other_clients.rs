//! The folders of other cloud clients on this computer.
//!
//! DriveCraft refuses these folders: two clients that sync the same folder
//! can delete files. On macOS the current apps of OneDrive, Google Drive,
//! Dropbox, and Box keep their folders in `~/Library/CloudStorage`, which
//! `check_local_dir` refuses already.

use std::path::{Path, PathBuf};

/// The folders that other cloud clients use:
/// - OneDrive on Windows: each account of the official app
///   (`HKCU\Software\Microsoft\OneDrive\Accounts\*\UserFolder`);
/// - OneDrive on Linux: the `sync_dir` of the `onedrive` client (abraunegg);
/// - Dropbox: the folders in its `info.json`, on all systems;
/// - Box Drive and the old Google "Backup and Sync" app on macOS and
///   Windows: `~/Box` and `~/Google Drive`;
/// - the default folders of pCloud Drive, kDrive, and Yandex Disk;
/// - iCloud Drive: `~/Library/Mobile Documents` on macOS (the system syncs
///   it), and `~/iCloudDrive` of the iCloud app for Windows;
/// - the default folders of the MEGA app: `~/MEGA` and the older `~/MEGAsync`;
/// - Nextcloud: the folders in `nextcloud.cfg` of the desktop client, and
///   its default folder `~/Nextcloud`;
/// - Koofr: the folder `Koofr` on the desktop, which its app makes at the
///   first start.
pub fn folders(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(windows)]
    out.extend(windows_app_folders());
    #[cfg(target_os = "linux")]
    if let Some(dir) = crate::flatpak::host_config_dir(home) {
        out.extend(abraunegg_folder(&dir.join("onedrive"), home));
    }
    for cfg in nextcloud_config_files(home) {
        if let Ok(text) = std::fs::read_to_string(cfg) {
            out.extend(nextcloud_folders(&text));
        }
    }
    for info in dropbox_info_files(home) {
        if let Ok(text) = std::fs::read_to_string(info) {
            out.extend(dropbox_folders(&text));
        }
    }
    if cfg!(any(target_os = "macos", windows)) {
        out.push(home.join("Box"));
        out.push(home.join("Google Drive"));
    }
    if cfg!(target_os = "macos") {
        out.push(home.join("Library/Mobile Documents"));
    }
    if cfg!(windows) {
        out.push(home.join("iCloudDrive"));
    }
    // Only a folder that exists: `check_local_dir` refuses the folders around
    // it too, and the desktop is a correct folder for an account.
    out.extend(koofr_folders(home).into_iter().filter(|dir| dir.is_dir()));
    // The default folders of the apps of pCloud, kDrive, and Yandex Disk.
    for name in [
        "pCloud Drive",
        "kDrive",
        "Yandex.Disk",
        "Yandex.Disk.localized",
        "MEGA",
        "MEGAsync",
        "Nextcloud",
    ] {
        out.push(home.join(name));
    }
    out
}

/// The folders that the Koofr app uses, also when they do not exist. An
/// account must not make one of them: DriveCraft would refuse it at the next
/// sync, because it looks like the folder of the app.
pub fn koofr_folders(home: &Path) -> Vec<PathBuf> {
    // The desktop can have another place or name (OneDrive on Windows, the
    // language on Linux).
    [Some(home.join("Desktop")), dirs::desktop_dir()]
        .into_iter()
        .flatten()
        .map(|desktop| desktop.join("Koofr"))
        .collect()
}

/// The places where the Nextcloud desktop client writes `nextcloud.cfg`.
fn nextcloud_config_files(home: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if cfg!(target_os = "macos") {
        files.push(home.join("Library/Preferences/Nextcloud/nextcloud.cfg"));
    }
    #[cfg(target_os = "linux")]
    if let Some(dir) = crate::flatpak::host_config_dir(home) {
        files.push(dir.join("Nextcloud/nextcloud.cfg"));
    }
    if cfg!(windows)
        && let Some(dir) = std::env::var_os("APPDATA")
    {
        files.push(PathBuf::from(dir).join("Nextcloud").join("nextcloud.cfg"));
    }
    files
}

/// The local folders in a `nextcloud.cfg`: each sync folder of each
/// account, for example `0\Folders\1\localPath=/Users/me/Nextcloud/`. The
/// folders with virtual files have a different group
/// (`FoldersWithPlaceholders`), with the same key.
fn nextcloud_folders(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(key, _)| key.trim().ends_with("\\localPath"))
        .map(|(_, value)| value.trim().trim_matches('"').trim_end_matches(['/', '\\']))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// The places where the Dropbox app writes `info.json`.
fn dropbox_info_files(home: &Path) -> Vec<PathBuf> {
    let mut files = vec![home.join(".dropbox/info.json")];
    if cfg!(windows) {
        for var in ["APPDATA", "LOCALAPPDATA"] {
            if let Some(dir) = std::env::var_os(var) {
                files.push(PathBuf::from(dir).join("Dropbox").join("info.json"));
            }
        }
    }
    files
}

/// The folders in a Dropbox `info.json`: one for each account, for example
/// `{"personal": {"path": "/Users/me/Dropbox", ...}, "business": {...}}`.
fn dropbox_folders(text: &str) -> Vec<PathBuf> {
    let Ok(serde_json::Value::Object(accounts)) = serde_json::from_str(text) else {
        return Vec::new();
    };
    accounts
        .values()
        .filter_map(|a| a["path"].as_str())
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .collect()
}

#[cfg(windows)]
fn windows_app_folders() -> Vec<PathBuf> {
    let Ok(accounts) = windows_registry::CURRENT_USER.open(r"Software\Microsoft\OneDrive\Accounts")
    else {
        return Vec::new();
    };
    let Ok(names) = accounts.keys() else {
        return Vec::new();
    };
    names
        .filter_map(|name| accounts.open(&name).ok()?.get_string("UserFolder").ok())
        .filter(|folder| !folder.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// The sync folder of the abraunegg client, if its settings folder exists.
/// Without a `sync_dir` line, the client uses `~/OneDrive`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn abraunegg_folder(config_dir: &Path, home: &Path) -> Option<PathBuf> {
    if !config_dir.is_dir() {
        return None;
    }
    let text = std::fs::read_to_string(config_dir.join("config")).unwrap_or_default();
    let value = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .find(|(key, _)| key.trim() == "sync_dir")
        .map(|(_, value)| value.trim().trim_matches('"').to_string())
        .unwrap_or_else(|| "~/OneDrive".into());
    match value.strip_prefix("~/") {
        Some(rest) => Some(home.join(rest)),
        None if value == "~" => Some(home.to_path_buf()),
        None => Some(PathBuf::from(value)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn the_icloud_drive_folder_is_a_client_folder() {
        let home = PathBuf::from("/home/demo");
        let icloud = if cfg!(target_os = "macos") {
            Some(home.join("Library/Mobile Documents"))
        } else if cfg!(windows) {
            Some(home.join("iCloudDrive"))
        } else {
            None
        };
        if let Some(dir) = icloud {
            assert!(folders(&home).contains(&dir));
        }
    }

    #[test]
    fn the_koofr_folder_on_the_desktop_is_a_client_folder() {
        let home = std::env::temp_dir().join("drivecraft-koofr-client-test");
        let _ = fs::remove_dir_all(&home);
        let desktop = home.join("Desktop");
        fs::create_dir_all(&desktop).unwrap();
        let koofr = desktop.join("Koofr");
        assert!(!folders(&home).contains(&koofr), "no Koofr app");
        let check = |dir: &Path| crate::settings::check_local_dir(dir, &home, &[]);
        assert!(check(&desktop).is_ok(), "the desktop is a correct folder");
        assert!(check(&koofr).is_err(), "the app could make this folder");
        assert_eq!(
            crate::settings::new_account_dir(&desktop, "Koofr", &koofr_folders(&home)),
            desktop.join("Koofr 2")
        );

        // A file with this name is not the folder of the app.
        fs::write(&koofr, "text").unwrap();
        assert!(!folders(&home).contains(&koofr), "a file");
        assert!(check(&desktop).is_ok(), "a file on the desktop");
        fs::remove_file(&koofr).unwrap();

        fs::create_dir_all(&koofr).unwrap();
        assert!(folders(&home).contains(&koofr));
        assert!(check(&koofr).is_err());
        assert!(check(&desktop).is_err(), "the folder around it");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn nextcloud_folders_come_from_nextcloud_cfg() {
        let text = "[General]\nclientVersion=3.16.0\n\n[Accounts]\n\
                    0\\Folders\\1\\localPath=/Users/me/Nextcloud/\n\
                    0\\Folders\\1\\targetPath=/\n\
                    1\\FoldersWithPlaceholders\\2\\localPath=C:/Users/me/Work Cloud/\n\
                    0\\url=https://cloud.example.com\n";
        assert_eq!(
            nextcloud_folders(text),
            vec![
                PathBuf::from("/Users/me/Nextcloud"),
                PathBuf::from("C:/Users/me/Work Cloud")
            ]
        );
        assert!(nextcloud_folders("").is_empty());
    }

    #[test]
    fn dropbox_folders_come_from_info_json() {
        let text = r#"{"personal": {"path": "/Users/me/Dropbox", "host": 1},
                       "business": {"path": "/Users/me/Dropbox (Acme)"}}"#;
        let mut found = dropbox_folders(text);
        found.sort();
        assert_eq!(
            found,
            vec![
                PathBuf::from("/Users/me/Dropbox"),
                PathBuf::from("/Users/me/Dropbox (Acme)")
            ]
        );
        assert!(dropbox_folders("not json").is_empty());
        assert!(dropbox_folders("{\"personal\": {}}").is_empty());
    }

    #[test]
    fn abraunegg_folder_reads_sync_dir_or_uses_the_default() {
        let base = std::env::temp_dir().join("drivecraft-abraunegg-test");
        let _ = fs::remove_dir_all(&base);
        let home = PathBuf::from("/home/demo");
        let config = base.join("onedrive");
        assert_eq!(abraunegg_folder(&config, &home), None, "not installed");

        fs::create_dir_all(&config).unwrap();
        assert_eq!(
            abraunegg_folder(&config, &home),
            Some(home.join("OneDrive"))
        );

        fs::write(
            config.join("config"),
            "# sync_dir = \"~/Old\"\nskip_file = \"~*\"\n  sync_dir = \"~/Cloud/OneDrive\"\n",
        )
        .unwrap();
        assert_eq!(
            abraunegg_folder(&config, &home),
            Some(home.join("Cloud/OneDrive"))
        );

        fs::write(config.join("config"), "sync_dir = \"/data/od\"\n").unwrap();
        assert_eq!(
            abraunegg_folder(&config, &home),
            Some(PathBuf::from("/data/od"))
        );
        let _ = fs::remove_dir_all(&base);
    }
}
