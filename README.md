<div align="center">
<img src="docs/icon.png" width="128" alt="DriveCraft" />
<h1>DriveCraft</h1>
<p><strong>A light, private, open source replacement for the apps of OneDrive, Dropbox, Box, and more. Built on rclone.</strong></p>
<p>
<a href="https://github.com/fballiano/drivecraft/releases/latest"><img src="https://img.shields.io/github/v/release/fballiano/drivecraft?style=for-the-badge&color=6C5CE7&labelColor=1B1F23" alt="Latest release" /></a>
<a href="https://github.com/fballiano/drivecraft/releases"><img src="https://img.shields.io/github/downloads/fballiano/drivecraft/total?style=for-the-badge&color=6C5CE7&labelColor=1B1F23" alt="Downloads" /></a>
<img src="https://img.shields.io/badge/macOS%20%7C%20Windows%20%7C%20Linux-6C5CE7?style=for-the-badge&labelColor=1B1F23" alt="macOS, Windows, and Linux" />
<a href="LICENSE-MIT"><img src="https://img.shields.io/badge/licence-MIT%20or%20Apache--2.0-6C5CE7?style=for-the-badge&labelColor=1B1F23" alt="MIT or Apache 2.0 licence" /></a>
</p>
<p><a href="https://github.com/fballiano/drivecraft/releases/latest"><img src="https://img.shields.io/badge/Download-6C5CE7?style=for-the-badge&labelColor=6C5CE7&logo=data:image/svg%2Bxml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCIgZmlsbD0ibm9uZSIgc3Ryb2tlPSIjZmZmIiBzdHJva2Utd2lkdGg9IjIiIHN0cm9rZS1saW5lY2FwPSJyb3VuZCIgc3Ryb2tlLWxpbmVqb2luPSJyb3VuZCI+PHBhdGggZD0iTTQgMTd2MmEyIDIgMCAwIDAgMiAyaDEyYTIgMiAwIDAgMCAyIC0ydi0yIi8+PHBhdGggZD0iTTcgMTFsNSA1bDUgLTUiLz48cGF0aCBkPSJNMTIgNGwwIDEyIi8+PC9zdmc+" alt="Download" height="36" /></a></p>
</div>

<table align=center><tr><td align=center>
<strong>If you find my work valuable, please consider sponsoring</strong><br />
<a href="https://github.com/sponsors/fballiano" target=_blank title="Sponsor me on GitHub"><img src="https://img.shields.io/badge/sponsor-30363D?style=for-the-badge&logo=GitHub-Sponsors&logoColor=#white" alt="Sponsor me on GitHub" /></a>
<a href="https://www.buymeacoffee.com/fballiano" target=_blank title="Buy me a coffee"><img src="https://img.shields.io/badge/Buy_Me_A_Coffee-FFDD00?style=for-the-badge&logo=buy-me-a-coffee&logoColor=black" alt="Buy me a coffee" /></a>
<a href="https://www.paypal.com/paypalme/fabrizioballiano" target=_blank title="Donate via PayPal"><img src="https://img.shields.io/badge/PayPal-00457C?style=for-the-badge&logo=paypal&logoColor=white" alt="Donate via PayPal" /></a>
</td></tr></table>

---

Replace the official apps of OneDrive, Dropbox, Box, and more with one light,
private, open source app. Large companies make the official apps, and you
cannot see their code. DriveCraft is open source, sends no telemetry, and
puts no server of its own between your computer and your cloud.

DriveCraft keeps real copies of your cloud files in a folder on your computer,
and syncs them in both directions. You select the folders that sync; the
other folders stay only online. It works with OneDrive, Google Drive, Dropbox,
Box, pCloud, kDrive, HiDrive, Yandex Disk, iCloud Drive, MEGA, Nextcloud, SFTP
servers, SMB network shares (a NAS or Windows), S3 storage, pixeldrain, and
Koofr, and with more than one account at a time.

DriveCraft runs on macOS, Windows, and Linux. For the sync, it uses
[rclone](https://rclone.org), a tool that people trust with their files for
more than ten years. DriveCraft includes rclone, so you install nothing else.

<p align="center"><img src="docs/demo.webp" width="800" alt="DriveCraft adds a Work account: you select its folders, start the sync, and see each file while it downloads. Then a folder gets files on demand, and a file downloads when you open its placeholder" /></p>

## Highlights

- **Open source.** Anyone can read the code and examine what the app does.
  Use it at no cost, under the MIT or Apache 2.0 license.
- **Private.** No telemetry, no advertising, and no account with us. Your
  files go directly between your computer and your cloud.
- **Light.** A small, native app, written in Rust. It does not include a web
  browser, so it starts quickly and uses little memory.
- **Many clouds, many accounts.** Each account syncs to a folder of its own
  in `~/DriveCraft`, so the accounts never mix.
- **Selective sync.** Three choices for each folder: **On**, it syncs to
  this computer; **Off**, it stays only online; **On demand**, see below.
- **Files on demand.** A folder can show a placeholder for each file. A file
  downloads when you open it, and **Keep only online** makes it a placeholder
  again, also from the right-click menu.
- **You choose first.** After a sign-in, nothing downloads until you select
  the folders and start the first sync.
- **Live activity.** See each file while it transfers, and each file that a
  sync changed.
- **Safe by design.** A missing folder stops the sync, so it cannot delete
  your files online. A file that changed on both sides keeps both versions until you choose one.
  DriveCraft refuses the folders of other cloud apps.
- **In the tray.** DriveCraft runs in the menu bar or the system tray, like
  the official apps.

## Built on rclone

DriveCraft does not write a new sync engine. It puts a simple app on top of rclone, a tool that people trust with their files.

- **Tested for more than ten years.** [rclone](https://rclone.org) is an open source tool for more than 70 cloud storage services. Many people and companies use it every day to move, sync, and back up their files. DriveCraft uses its two-way sync and its sign-in for each cloud.
- **rclone is included.** Each package contains a tested version of rclone. DriveCraft uses its own rclone configuration, so it never changes your own rclone accounts.
- **One Rust code base.** The same code makes the app for macOS, Windows, and Linux, on x64 and Arm processors. The window uses [egui](https://github.com/emilk/egui), a fast user interface library for Rust.

## Install

### macOS

DriveCraft needs macOS 11 or later.

```bash
brew install --cask drivecraft
```

To update:

```bash
brew update
brew upgrade --cask drivecraft
```

Did you install DriveCraft from the tap `fballiano/tap`? Then `brew update` moves it to the cask in official Homebrew. You do not need to install it again.

Or download the disk image (`.dmg`) or the zip for your Mac from the
[latest release](https://github.com/fballiano/drivecraft/releases/latest):
`aarch64` or `arm64` for Apple silicon, `x86_64` or `x64` for Intel. Then
drag **DriveCraft** into **Applications**.

DriveCraft is signed with an Apple Developer ID and notarized by Apple, so it
opens like any other application.

### Windows

With [Scoop](https://scoop.sh):

```powershell
scoop bucket add fballiano https://github.com/fballiano/scoop-bucket
scoop install fballiano/drivecraft
```

To update, run `scoop update drivecraft`.

With [winget](https://learn.microsoft.com/windows/package-manager/winget/):

```powershell
winget install FabrizioBalliano.DriveCraft
```

To update, run `winget upgrade FabrizioBalliano.DriveCraft`.

Or download the installer for your computer from the
[latest release](https://github.com/fballiano/drivecraft/releases/latest):
`DriveCraft-<version>-windows-x64-setup.exe`, or `arm64` for Arm. It installs
DriveCraft for your user, without administrator rights, and adds it to the
Start menu. The zip file has the same app without an installer: extract it,
and start `DriveCraft.exe`. Keep `rclone.exe` in the same folder.

When you uninstall DriveCraft, the uninstaller asks if it must also remove
the settings. The settings include your accounts, their sign-ins, and the file
lists of the sync. Select **No** if you install DriveCraft again later. The
uninstaller never removes your synced files.

The app has no signature yet, so on the first start Windows can show
"Windows protected your PC". Click **More info**, then **Run anyway**. Scoop
installs give no warning.

### Linux

Download a package for your computer (x64 or Arm) from the
[latest release](https://github.com/fballiano/drivecraft/releases/latest):

- **.deb:** for Debian 12, Ubuntu 22.04, and newer versions. Install it with
  `sudo apt install ./DriveCraft-*.deb`.
- **.rpm:** for Fedora and openSUSE. Install it with
  `sudo dnf install ./DriveCraft-*.rpm`, or with
  `sudo zypper install --allow-unsigned-rpm ./DriveCraft-*.rpm`.
- **AppImage:** one file. Make it executable (`chmod +x DriveCraft-*.AppImage`),
  then start it. Keep the AppImage in the same place: the start at login uses
  its path. Some distributions need FUSE 2 (`libfuse2`) for an AppImage.
- **tar.gz:** extract it, and start `drivecraft`. Keep `rclone` in the same
  folder.

Your system does not update these packages. DriveCraft shows a new version on
the **Overview** page: download it, and install it in the same way. Then quit
DriveCraft and start it again: the old version runs until you quit it.

## Getting started

1. If you use the official app of your cloud, read
   [Change from the official app](#change-from-the-official-app) first.
2. Start DriveCraft, and select your cloud. Sign in in the browser window
   that opens.
3. Set the folders that you want only online to **Off**, then select
   **Start sync**.
4. To add one more account, select **Add account** in the sidebar.

## The app

- DriveCraft runs in the tray (the menu bar on macOS), like OneDrive.
- On macOS, DriveCraft has a Dock icon only while its window is open. Then the window is in Command-Tab and has a menu bar. When you close the window, the Dock icon goes away.
- Click the tray icon to open the window. Click it again to hide the window. Right-click it for a menu: status, **Sync now**, **Open DriveCraft folder**, **About DriveCraft**, and **Quit DriveCraft**.
- When you close the window, DriveCraft continues to run in the tray. Use **Quit DriveCraft** to stop it.
- DriveCraft starts when you sign in to the computer, after you add the first account. Then it starts in the tray, without its window. To stop this, turn off **Settings > Sync > Start at login**.
- When you installed DriveCraft from a download (a zip, an installer, a `.deb`, an `.rpm`, a `tar.gz`, or an AppImage), it asks GitHub once a day for a new version. Then **Overview** shows **Download**, which opens the release page. DriveCraft sends no data about you, and it has no server, so only GitHub sees the request. Homebrew, Scoop, Flatpak, and the AUR update DriveCraft themselves, so these installs do not check. To stop the check, turn off **Settings > Sync > Check for updates**.
  - macOS: a login item in `~/Library/LaunchAgents`. System Settings shows it in **General > Login Items**.
  - Windows: the `Run` key of your user in the registry.
  - Linux: a file in `~/.config/autostart`. In a Flatpak, the desktop asks for your permission.
- Only one DriveCraft runs at a time. When you start it again, the running DriveCraft shows its window.
- The sidebar has three pages for all accounts: **Overview**, **Activity**, and **Settings**. Under them, **Accounts** shows each account with its status and its storage use, and **Add account**.
- The page of an account has two tabs. **Folders** selects the folders that sync. **Account** shows the storage use, the local folder, **Full resync**, and **Sign out**.
- The design follows the "Studio" look of the Craft apps: the Inter font, Lucide icons, and the Studio colors. It follows the light or dark mode of the system. You can also select a mode in **Settings**.
- The app icon is a pelican, like the animals of the other Craft apps. A pelican carries its food in the pouch under its bill and flies with it. DriveCraft carries your files between your computer and the cloud. The lilac field is different from the blue of most cloud apps, and from the colours of the other Craft apps. The tray icon stays a cloud, because it shows the sync state at a small size.
- DriveCraft shows its text in the language of the system. To use a different language, select it in **Settings > Language**. See [Languages](#languages).

On Linux, the tray icon shows on KDE Plasma, Cinnamon, XFCE, MATE, Budgie, LXQt, and Ubuntu. Plain GNOME shows it only with the "AppIndicator and KStatusNotifierItem Support" extension.
On Wayland, an app cannot hide its window. There, closing the window removes it, and DriveCraft continues to sync in the tray, with no icon in the dock or the taskbar. A click on the tray icon opens the window again. On X11, the tray works as on macOS and Windows.

To render each page with demo data to `target/screenshots/`, run:

```
cargo test -p drivecraft screenshots -- --ignored
```

To test the tray icon on Linux in a Wayland session and in an X11 session, run `scripts/tray-test.sh`. It needs Docker, and writes screenshots and logs to `target/tray-test/`.

To make `docs/demo.webp` again, run `scripts/demo-animation.sh` (it needs ImageMagick). To make the store screenshots in `docs/screenshots` again, run `scripts/store-screenshots.sh` (it needs ImageMagick); it also copies the Overview screenshot to `docs/screenshot.png`, the screenshot of the website. To make `docs/social-preview.png` again, run `scripts/social-preview.sh` (it needs ImageMagick).

## Languages

DriveCraft shows its text in the language of the system. For a language that is not in this list, it uses English. To select a different language, use **Settings > Language**.

<table align=center>
<tr><td align=center>🇬🇧<br />English</td><td align=center>🇨🇿<br />Čeština</td><td align=center>🇩🇰<br />Dansk</td><td align=center>🇩🇪<br />Deutsch</td><td align=center>🇪🇸<br />Español</td></tr>
<tr><td align=center>🇫🇷<br />Français</td><td align=center>🇮🇹<br />Italiano</td><td align=center>🇳🇱<br />Nederlands</td><td align=center>🇳🇴<br />Norsk</td><td align=center>🇵🇱<br />Polski</td></tr>
<tr><td align=center>🇧🇷<br />Português</td><td align=center>🇫🇮<br />Suomi</td><td align=center>🇸🇪<br />Svenska</td><td align=center>🇻🇳<br />Tiếng Việt</td><td align=center>🇹🇷<br />Türkçe</td></tr>
<tr><td align=center>🇺🇦<br />Українська</td><td align=center>🇸🇦<br />العربية</td></tr>
</table>

In Arabic, the interface runs from right to left: the sidebar is on the right, and each row starts at the right.

To add a language or to correct a translation, see [Translate DriveCraft](#translate-drivecraft).

## Change from the official app

Do these steps in this order:

1. Wait until the official app shows that your files are up to date. Changes that are not uploaded are lost when you unlink the app.
2. In the settings of the official app, sign out or unlink this computer:
   - OneDrive: open **Account** and select **Unlink this Mac** (or **Unlink this PC**).
   - Dropbox: open **Account** and select **Unlink**.
   - Box Drive: select **Sign out**.

   After the unlink, a change in its folder does not change the cloud.
   If you uninstall the app without this step, macOS can keep an empty, protected folder in `~/Library/CloudStorage`.
3. Uninstall the official app.
4. Start DriveCraft and sign in. Select the folders that sync to this computer.

Do not copy or move files from the folder of the official app into the DriveCraft folder. DriveCraft downloads your files from the cloud.
A move before the unlink deletes the files in the cloud, and then DriveCraft deletes them on this computer too.
When DriveCraft has downloaded your files, you can delete the old folder.

## How it works

DriveCraft keeps one local folder for each account, with real copies of your files.
Each folder syncs to this computer, stays only online, or has [files on demand](#files-on-demand): placeholders that download when you open them.

- `~/DriveCraft` holds one folder for each account. The folder has the name of the provider: the first OneDrive account gets `~/DriveCraft/OneDrive`, the next one `~/DriveCraft/OneDrive 2`, a Dropbox account `~/DriveCraft/Dropbox`. You can rename an account; its folder does not change.
  No other client uses this name, so the folders of DriveCraft and of other clients never collide.
  You cannot select `~/DriveCraft` itself as the folder of an account. The folders of two accounts must not be the same, and one must not be inside the other.
- To put the folders of new accounts in a different folder, for example on a second disk, go to **Settings** > **Folder for new accounts** and click **Change…**. The folders of the current accounts do not move. To move one, click **Change…** in its **Account** tab. **Use default** sets `~/DriveCraft` again.
  If the folder is on a disk that is not connected, the sign-in of a new account stops.
- In **Folders**, each folder has three choices: **Off**, **On demand**, and **On**.
  A folder that is **On** syncs to this computer. A folder that is **Off** is not on this computer. It stays only online.
- The files in the root of the account always sync.
- A new account starts with all top-level folders on. DriveCraft does not sync it yet: it opens **Folders** of the account.
  Set the folders that you want only online to **Off**, then click **Start sync**. Only then does the first download start.
- When you set a folder to **Off**, the next sync uploads all local changes first. Then it deletes the local copy. The files stay online.
- The Personal Vault of OneDrive does not sync: Microsoft does not let other apps read it. DriveCraft usually finds it when you add the account, else at the first sync. Then it sets the vault to **Off** in **Folders**. If you set it to **On**, DriveCraft tries it again at the next sync. The name of the vault depends on the language of the account.
- When you make a new top-level folder in the local folder, it does not sync immediately. **Overview** shows the new folder.
  Select **Sync** to upload it. Select **Do not sync** to keep it only on this computer.
  The **Account** tab shows the folders that are only on this computer. You can sync them there later.
  Hidden folders (names that start with ".") are not shown.
- DriveCraft syncs each account at an interval (10 minutes by default), and when you click **Sync now**. Only one sync runs at a time; the accounts take turns.
- To keep a part of your connection free for other programs, set **Upload limit** or **Download limit** to on in **Settings**, then type the speed in MB/s. Each limit is for all accounts together, and both are off by default. A change applies at once, also to a sync that runs. 1 MB/s is approximately 8 Mbit/s. After a pause, the first 4 MB can go faster than the limit.
- To sync only one account, click **Sync now** in its row on Overview, or on its Account tab. That account syncs next, after the sync that runs now. The other accounts sync at their interval.
- **Sign out** removes the account from DriveCraft. A dialog asks what happens to its folder:
  - **Keep the folder on this computer**: the folder and its files stay. They do not sync any more.
  - **Move the folder to the Trash**: DriveCraft syncs one last time, then moves the folder to the Trash (the Recycle Bin on Windows). If the last sync fails, the account and the folder stay.
    The dialog names the folders that are only on this computer, because they go to the Trash too.
    If such a folder comes during the last sync, DriveCraft does not sign out. Sign out again to see the folder in the dialog.
    An account that never synced moves its folder to the Trash only when the folder is empty.
- **Activity** shows each file that a sync changed: downloaded, uploaded, deleted on this computer, or deleted online.
  DriveCraft compares lists of the synced local files before and after each sync. It keeps the last list of each account in `snapshot-<id>.json` in the settings folder.
- OneDrive and Google Drive block the download of files that they mark as infected with a virus. DriveCraft reports each such file one time in **Activity**, then skips it in later syncs.
  To download these files anyway, turn on **Settings > Sync > Download blocked files**. Scan such files before you open them.
- Some providers do not report the storage use. Then the **Account** tab says so.
- A provider can end a sign-in, for example after you change your password. Then DriveCraft stops the sync of that account and shows **Sign in again** in **Overview** and on the account page. Your files stay on this computer. After the new sign-in, the sync continues.
  To sign in again at a different time, use **Sign in again** on the **Account** tab.
- Some providers can have two files whose names differ only in the letter case, for example `a.txt` and `A.txt`. macOS and Windows can have only one of them in a folder. DriveCraft then syncs one of the two. The other one stays only online, and DriveCraft shows a message. To sync both, rename one of them online.
- When a file changed on this computer and online since the last sync, DriveCraft keeps both versions. The newer version keeps the name. The other version gets a copy with "conflict" in the name, for example `report.conflict1.docx`, on both sides. **Activity** shows it as a conflict copy.
  Then **Overview** shows a conflict card with the files that changed on the two sides. Click **Resolve conflicts** to open the conflict window. It shows each version with its origin (this computer or online), the time of the change, and the size. **Open** opens a version.
  - **Keep this version**: DriveCraft moves the other versions to the Trash, and the kept version gets the original name. The next sync sends the kept version online and deletes the other versions online.
  - **Keep all**: all versions stay, each with its own name. DriveCraft does not ask again.
  When you delete or rename a conflict copy yourself, DriveCraft does not ask about that file.
- DriveCraft never syncs system files: `.DS_Store`, `._*`, `Thumbs.db`, `desktop.ini`, and Office lock files (`~$*`, `.~lock.*`). Dropbox also refuses `.dropbox`, `.dropbox.attr`, and the folder icons of macOS (`Icon`), so for Dropbox these files stay only on this computer.

DriveCraft refuses a folder that a different cloud app syncs, because two apps that sync the same folder can delete files:

- macOS: all folders in `~/Library/CloudStorage`, and links into that location (for example `~/OneDrive`). macOS gives this location to the apps of OneDrive, Google Drive, Dropbox, and Box.
- Windows: the folder of each account in the official OneDrive app.
- Linux: the `sync_dir` folder of the `onedrive` client.
- All systems: the folders of the Dropbox app (from its `info.json`).
- macOS and Windows: `~/Box` (Box Drive) and `~/Google Drive` (the old Google app).
- All systems: `~/pCloud Drive`, `~/kDrive`, and `~/Yandex.Disk`, the default folders of these apps.
- iCloud Drive: `~/Library/Mobile Documents` on macOS, and `~/iCloudDrive` of the iCloud app for Windows.
- All systems: the folder `Koofr` on the desktop, if it exists. The Koofr app makes it.
- All systems: `~/MEGA` and `~/MEGAsync`, the folders of the MEGA app.
- All systems: the folders of the Nextcloud desktop app (from its `nextcloud.cfg`), and `~/Nextcloud`.

Google Drive for desktop on Windows uses a separate drive letter (for example `G:`). DriveCraft refuses the root of that drive, but not yet a folder inside it.

DriveCraft does the check when you select a folder, and again before each sync.

## Files on demand

A folder can be **On demand**. Its files stay online, and the folder on this computer has a placeholder for each file. A file downloads only when you open it.

- In **Folders**, select **On demand** in the row of a folder. You can select it for a folder that is **Off** or **On**. For a folder that is **On**, the sync starts at once: it uploads your changes first, then each file that is the same as online becomes a placeholder.
- The first row of **Folders**, **Files in the root**, is for the files that are not in a folder. It has **On demand** and **On**.
- A placeholder is an empty file with the name of the file and `.drivecraft` at the end, for example `report.pdf.drivecraft`. It uses no space. Its icon shows the DriveCraft pelican on a page.
- A subfolder that you did not open is one placeholder too, for example `2019.drivecraft`. DriveCraft lists its content online only when you open it.
- **To open a file**, double-click its placeholder. DriveCraft downloads the file in the background, then opens it with its default app. **Overview** shows the progress, and Finder shows it on the icon of the placeholder (macOS). A folder placeholder becomes a real folder with placeholders, and opens in the file manager. You can also remove `.drivecraft` from the name of a file placeholder: the file downloads.
- **To download without opening**, right-click placeholders and select **DriveCraft: Download** (macOS, in **Quick Actions** or **Services**) or **Download** (Windows).
- A downloaded file syncs like any other file. A new file that you save in the folder syncs too. For example, if you open a zip file and your system unzips it next to the zip file, the new folder syncs.
- When you delete a downloaded file that synced at least once, the next sync deletes it online too, with the same rules as for placeholders (below). If the file did not sync yet, if it changed online, or after **Full resync**, it gets a placeholder and stays online. When the **On demand** folder itself is missing, DriveCraft deletes nothing online: the files get placeholders.
- When a downloaded file is deleted online and did not change on this computer, the next sync moves it to the Trash of this computer. If it changed on this computer, it uploads again.
- When more than 20 files, and more than half of the downloaded files, changed or were deleted at the same time, DriveCraft does not sync these changes. It asks in **Overview** first. The other files sync. This protects your files, for example from a program that changes all files.
- **To free the space of files**, select **Keep only online**: under the name of the folder in **Folders**, or in the right-click menu of files and folders (**DriveCraft: Keep Only Online** on macOS, **Keep only online** on Windows). The sync starts at once: it uploads your changes first, then each file that is the same as online becomes a placeholder. **Overview** shows the progress. DriveCraft compares each file with the online file by its hash. A provider without hashes (MEGA, iCloud Drive, SMB, SFTP without hashes) has no hash to compare, so DriveCraft uses the file lists of the last sync: the file must have the same size and modification time on both sides. A file with changes that did not sync stays on this computer.
- When you rename or move a placeholder, the next sync renames or moves the file online.
- When you delete a placeholder, the next sync deletes the file online. DriveCraft asks first, in **Overview**, when you delete a folder placeholder or more than 20 placeholders at once. It always asks for SFTP, SMB, S3, HiDrive, iCloud Drive, Nextcloud, pixeldrain, and Koofr: these providers have no online trash, or DriveCraft does not know if they have one. Select **Keep online** to get the placeholders back.
- If you save a file with the name of a file that is only online, DriveCraft gives your file a conflict name, for example `report.conflict1.pdf`, and syncs it. The online file stays.
- Programs see the name of the placeholder, not the name of the file: an open dialog or a search shows `report.pdf.drivecraft`. Open the placeholder in the file manager first.
- On macOS, Finder always shows `.drivecraft`. macOS never hides an extension when the rest of the name ends with another extension (`report.pdf`), to stop fake names such as `invoice.pdf.app`. Windows hides `.drivecraft` when "File name extensions" is off in File Explorer.
- DriveCraft registers the file type `.drivecraft` on macOS, Windows, and Linux. The Flatpak and the Linux packages register it at the install; the Windows installer, the zip, the tar.gz, and the AppImage register it when DriveCraft starts. Linux has no right-click items: each file manager has its own format. Use **Keep only online** in the app.
- The right-click items are menu items only. They add no process in the background and no login item. On macOS, if they do not show, turn them on in **System Settings > Keyboard > Keyboard Shortcuts > Services > Files and Folders**.

When a sync finds a file with different content on the two sides, and there is no earlier sync to compare with, DriveCraft keeps the newer version. This occurs at the first sync. After **Full resync**, DriveCraft compares the files with the last sync. If both versions changed, both stay (not on MEGA, where this computer has priority).

When more than 20 files, and more than half of the files in the folders that are **On**, were changed or deleted on this computer at the same time, the sync of the account stops. It also stops when more than half of these files were deleted online. This protects your files, for example from a program that changes all files. **Overview** shows the files and asks you. For example, this occurs when you replace a large folder with a new version. DriveCraft does not ask about files that were changed online.

- If you made these changes, select **I made these changes: sync them**. The next sync sends the deletes and the edits to the other side. If you then delete many more files, DriveCraft asks again.
- If you want the deleted files back, select **Full resync** on the **Account** tab. It never deletes files. If many files were changed on this computer, it asks about them first.

## Security

DriveCraft has no server. Your files and your sign-in go only between your computer and your cloud.

- **rclone does the sync.** DriveCraft has no sync engine of its own. It uses rclone, a tool that many people trust with their files.
- **Your password stays with your provider.** For most providers, you sign in on the web page of the provider. iCloud Drive and MEGA need your password in DriveCraft. DriveCraft uses it for the sign-in only and does not keep it. Nextcloud gives DriveCraft an app password for this device, which you can revoke in Nextcloud. Koofr uses an app password that you make on its website and can revoke there. SMB network shares are the exception: DriveCraft keeps the password of the user on your server, so make a separate user for DriveCraft. pixeldrain uses an API key that you make on its website and can delete there. Google Drive uses a Google app that you make, and only you use it.
- **No data about you.** DriveCraft sends no telemetry. It only checks for updates one time each day, and you can turn this off.
- **Open source.** Anyone can examine the code. GitHub builds the packages in public, and Apple notarizes the macOS app.
- **Private settings.** On macOS and Linux, other users of this computer cannot open the settings folder.

**One limit:** rclone keeps the sign-in token in a file in the settings folder. Other programs that you run can read this file. If you lose your computer, remove the access of "rclone" in the security settings of your cloud provider. For Nextcloud, remove the device "DriveCraft" in **Settings > Security > Devices & sessions**. For Koofr, revoke the app password on its website. For an SMB share, remove the user on your server, or change its password. For iCloud Drive and MEGA, change your password. For S3 storage and pixeldrain, delete the key on the website of your provider. For Google Drive, delete the client of your Google app in Google Cloud.

<details>
<summary>Technical details</summary>

- DriveCraft controls rclone through the rclone API on `127.0.0.1` only. Each start makes a new random password of 256 bits for this API.
- Passwords go to rclone through this API, never on the command line. DriveCraft removes them from the rclone file after the sign-in, and also at the next start after a crash.
- Nextcloud is different: WebDAV has no session, so rclone needs a password for each request. DriveCraft keeps the app password of this device (not your Nextcloud password) in the rclone file, in the obscured form of rclone. Obscured is not encrypted: the same limit as the sign-in tokens applies.
- An SFTP account signs in with an SSH key of this computer. The private key is in the settings folder, with mode 600 and no passphrase: the same limit as the sign-in tokens applies. rclone keeps the host key of the server in the rclone file and refuses a different key.
- S3 storage is also different: rclone signs each request with the keys. DriveCraft keeps the access key and the secret key in the rclone file. rclone keeps the secret key in plain text, not obscured.
- pixeldrain is the same: rclone sends the API key with each request. DriveCraft keeps it in the rclone file, in plain text.
- Koofr has no session too: rclone sends your email and the app password with each request. DriveCraft keeps the app password (not the password of your Koofr account) in the rclone file, in the obscured form of rclone, as for Nextcloud.
- An SMB server asks for the password at each connection. DriveCraft keeps the password in the rclone file, in the obscured form of rclone, as for Nextcloud.
- Google Drive: rclone needs the client ID and the client secret of your Google app each time it renews the sign-in. DriveCraft gives them to rclone through the rclone API, and keeps them in the rclone file, in plain text. Without your sign-in token, they give no access to your files.
- The settings folder has mode 700. `rclone.conf` and `rclone-session.json` have mode 600. At each start, DriveCraft sets mode 600 on `rclone.conf` again, if other users can read it.
- **Sign in again** in the browser uses a separate file, `sign-in.conf`, with mode 600. DriveCraft deletes it after the sign-in, and also at the next start after a crash.
- DriveCraft has its own `rclone.conf`. It does not read or change the accounts of your own rclone.
- The build downloads one fixed rclone version from rclone.org and compares it with the SHA-256 list of that release. DriveCraft never uses a different rclone from your computer.
- The update check uses the GitHub API. It never downloads or installs code.
- The rclone log does not include debug data from the sign-in.

</details>

## Questions and answers

### Is DriveCraft an app for rclone?

Yes. DriveCraft is an easy app for the two-way sync of rclone, the same on macOS, Windows, and Linux. You do not use the command line, and you do not install rclone: DriveCraft includes it.
DriveCraft does not write a new sync engine. rclone does the sign-in and the sync; DriveCraft adds the window, the tray icon, the folder selection, and the safety checks.

### Why not use rclone bisync directly?

You can. DriveCraft uses the same rclone. It adds these parts:

- A sign-in for each provider, and three choices for each folder.
- Checks before each sync. For example, a missing local folder stops the sync.
- Safe settings for bisync. A full resync keeps the newer version, and a file that changed on both sides keeps both versions.
- A tray icon, a sync at an interval, and a list of each file that a sync changed.
- More accounts, each in a folder of its own. DriveCraft uses its own rclone configuration, so it does not change your rclone accounts.

### Is a two-way sync safe for my files?

A two-way sync also syncs deletes. When you delete a file on this computer, the next sync deletes it online too. DriveCraft has checks against the errors that cause large deletes (see [How it works](#how-it-works)):

- A missing local folder stops the sync.
- When most of your files were changed or deleted at the same time, DriveCraft asks first.
- A full resync never deletes files.
- Before DriveCraft removes the local copy of a folder that you set to **Off**, it uploads the changes in that folder.
- DriveCraft refuses the folders of other cloud apps.

DriveCraft is a new project. Keep a backup of the files that you cannot lose. Most providers also keep deleted files in an online recycle bin for some days.

### What happens when a file changes on this computer and online?

DriveCraft keeps both versions. The newer version keeps the name. The other version gets a copy with "conflict" in the name, for example `report.conflict1.docx`. MEGA works differently: see [Providers](#providers).
Then **Overview** asks you to choose the version to keep. The other versions go to the Trash, so you can get them back. You can also keep all versions. See [How it works](#how-it-works).

### Does DriveCraft have placeholder files, like Files On-Demand?

Yes. Make a folder **On demand**, and DriveCraft shows a placeholder for each file. A file downloads when you open its placeholder. See [Files on demand](#files-on-demand).
The placeholders have the suffix `.drivecraft`, so programs other than the file manager see that name. Placeholders with the real name of the file are not planned. They need a different engine on each system (File Provider on macOS, Cloud Files on Windows), and File Provider moves the folder to `~/Library/CloudStorage`.
Status icons in Finder and Explorer are not planned either. They need an extension that always runs in Finder and in Explorer.

### How fast does a change sync?

DriveCraft syncs each account every 10 minutes by default. To sync immediately, click **Sync now**. The button at the top of Overview syncs all accounts; the button in the row of an account syncs only that account. A sync each time a local file changes is not planned. Each sync reads the list of all files on the two sides, so a sync after each save is slow and makes many requests to the provider. Use a shorter interval or **Sync now**.

### Can I sync a NAS?

Yes. Use [SFTP](#providers) if your NAS has it: DriveCraft then signs in with a key, and keeps no password. Else use SMB.
NFS is not planned, because rclone cannot connect to an NFS server.

To only open the files, mount the share in your system. Use DriveCraft when you want a copy that also works offline.

### Does DriveCraft show notifications?

No. The tray icon shows when a sync has a problem or when an account needs a new sign-in. **Overview** shows the questions, for example a file that changed on this computer and online.

### Can DriveCraft see my files or my password?

DriveCraft has no server. Your files go directly between your computer and your cloud.
For most providers, you sign in in your browser, so DriveCraft never sees your password. For Nextcloud, DriveCraft gets an app password for this device, which you can revoke in Nextcloud. For iCloud Drive and MEGA, DriveCraft gives the password to rclone for the sign-in only, and then removes it. For an SMB network share, DriveCraft keeps the password on this computer, because the server asks for it at each connection.
DriveCraft sends no telemetry. The only request that it makes for itself is the daily check for updates, and you can turn it off.
For more, see [Security](#security).

### Why must I make a Google app for Google Drive?

Each program that signs in to Google Drive needs a Google app. rclone's shared app stops working during 2026. An app for all DriveCraft users needs a long review by Google. Your own app needs no review, because only you use it. See [Google Drive](#google-drive).

### What does DriveCraft cost?

Nothing. DriveCraft is open source, under the MIT or Apache 2.0 license. To support the work, use the sponsor links at the top of this page.

## GenAI transparency

DriveCraft follows the same rules as [Maho](https://mahocommerce.com), the open source ecommerce platform of the same author
(read the [Maho GenAI transparency statement](https://mahocommerce.com/about/genai-transparency/)).

Generative AI is part of the daily work on DriveCraft. We do not hide it. It lets one person make and maintain an app for three operating systems and ten clouds.
Our primary tool is Claude Code, with the Claude models of Anthropic. AI helps to write and refactor the code, to write tests, and to write the documentation.
An image model made the picture of the app icon, with the icons of the Craft apps as a style reference. VectorCraft traced it. [`app-icon.md`](crates/app/assets/app-icon.md) gives the steps.

A large amount of human work stays: to define the features and the safety rules, to design the app, to review the code, to test with real accounts, and to answer issues.
Automated checks control each change: `cargo fmt`, `cargo clippy` with all warnings as errors, and the tests on macOS, Windows, and Linux.
The rules that protect your files are in [`AGENTS.md`](AGENTS.md), and each change must keep them. The maintainer reviews each change. We never release changes that only an AI made.

AI use in your pull requests is welcome. You do not have to declare it, but you must understand the code that you send and stand behind it.

## Structure

```
crates/core   The core. It controls rclone and contains all sync logic. It has no UI code.
crates/app    The egui UI. It only sends commands to the core and shows events.
i18n/         The translations, one catalog for each language.
scripts/      Packaging scripts.
```

The core starts `rclone rcd` and uses the rclone remote control API:

- The API listens on 127.0.0.1 only.
- The API needs a random password. The password goes through environment variables.
- The sync uses `sync/bisync` with a generated filter file.

## Bundled rclone

DriveCraft includes rclone. You do not install rclone yourself.
DriveCraft never uses an rclone from the `PATH`. It always uses the bundled version, because that is the version that we test.

At build time, `crates/rclone-bundle/build.rs` does these steps:

1. It reads the target platform from Cargo, for example `osx-arm64` or `windows-amd64`.
   A cross build gets the rclone for the target, not for the build computer.
2. It downloads the rclone release in `RCLONE_VERSION` from downloads.rclone.org.
3. It verifies the SHA-256 checksum against the `SHA256SUMS` file of the release.
4. It gives the path of the binary to the compiler as `DRIVECRAFT_BUILD_RCLONE`.

At run time, DriveCraft looks for rclone in this order:

1. Next to the DriveCraft binary. In the macOS app bundle, this is `Contents/MacOS`.
   A release package puts rclone here.
2. The binary that the build downloaded. `cargo run` uses this binary.

For an offline build, set `DRIVECRAFT_RCLONE_BIN` to a local rclone binary.

To update rclone, change `RCLONE_VERSION` in `crates/rclone-bundle/build.rs`.

DriveCraft uses its own rclone configuration file, `rclone.conf` in the settings folder. It does not see or change the accounts of your own rclone.
An earlier version of DriveCraft used the default rclone file. At the first start with the new file, DriveCraft copies its accounts from the default file. The default file does not change.

rclone uses the MIT license. Each release package includes the rclone license text (`licenses/rclone.txt`).

## Build and run

You need Rust 1.95 or later.

1. Run `cargo run -p drivecraft`.
2. Click **Sign in with Microsoft**.
3. Log in to Microsoft in the browser window that opens.
4. Select the folders for this computer, then click **Start sync**.

To run the tests, use `cargo test`.

## Release

GitHub Actions builds DriveCraft for each push to `main` (`.github/workflows/build.yml`):

| Platform | Package |
|---|---|
| macOS (Apple silicon, Intel) | `DriveCraft.app` in a zip file and in a disk image (`.dmg`) |
| Windows (x64, Arm) | a zip file with `DriveCraft.exe` and `rclone.exe` |
| Linux (x64, Arm) | a `tar.gz` file with `drivecraft` and `rclone`, an AppImage, a `.deb`, and an `.rpm` |

The packages are in the artifacts of each workflow run.
To make a release, push a tag such as `v0.1.0`. The workflow then publishes a release with all packages. The Homebrew autobump bot then updates the cask in official Homebrew.
The release also has `SHA256SUMS.txt`, and copies of some packages with the names that [ArtCraft Launcher](https://github.com/storytold/craft-launcher) reads: `windows-<arch>-portable.zip` and `linux-<arch>.AppImage`.

The macOS app of a release has a Developer ID signature, and Apple notarizes it.
The packages of a normal push have only an ad-hoc signature. On the first start, macOS refuses to open such an app. Open it from **System Settings > Privacy & Security** with **Open Anyway**.
To get a signed package without a release, start the workflow by hand: **Actions > Build > Run workflow**.

To make a package on your computer, run `scripts/package.sh <target> <name> <version>`, for example:

```
scripts/package.sh aarch64-apple-darwin macos-arm64 0.1.0
```

## Translate DriveCraft

The code keeps the English text. Each language has a catalog in `i18n/<code>.tsv`, for example `i18n/it.tsv` for Italian. The catalogs use the format of the Craft apps, and the `craft-i18n` crate of the Craft apps reads them.

Each line of a catalog has three columns, with a TAB between them: the context, the English text, and the translation. Most lines have no context.

```
	Sync now	Sincronizza ora
@plural	{n} new folder in {name}|{n} new folders in {name}	{n} nuova cartella in {name}|{n} nuove cartelle in {name}
```

To correct a translation, change its third column.

To add a language:

1. Copy a catalog to `i18n/<code>.tsv`. Use the language code in lowercase, for example `ro` for Romanian or `pt-br` for Brazilian Portuguese.
2. Change the line `@id	language.name` to the name of the language in itself, for example `Română`.
3. Translate the third column of each line. Do not change the first two columns.
4. Keep each `{name}` placeholder: DriveCraft puts a name, a folder, or a number there. Keep a `…` at the end when the English has one.
5. For a line with the context `@plural`, write the plural forms of the language, with a `|` between them. Romanian, for example, has three forms: one, few, and other.
6. Keep the text short. Buttons and status labels have little space.
7. Add one line for the catalog to `CATALOGS` in `crates/core/src/i18n.rs`.
8. Run `cargo test -p drivecraft-core i18n`. The test shows each line that is missing, that the code does not use, or that has a different placeholder.
9. Run `cargo test -p drivecraft screenshots_languages -- --ignored`, and look at the pages of your language in `target/screenshots/languages`.

## License

DriveCraft is available under the MIT license or the Apache License 2.0, at your choice (`LICENSE-MIT`, `LICENSE-APACHE`).
`ATTRIBUTION.md` lists the parts that come from other projects, with their licenses.

## Files

| File | Location on macOS |
|---|---|
| Settings | `~/Library/Application Support/drivecraft/settings.toml` |
| Sync filter of each account | `~/Library/Application Support/drivecraft/filters-<id>.txt` |
| rclone log | `~/Library/Application Support/drivecraft/rclone.log` |
| File list of each account after its last sync | `~/Library/Application Support/drivecraft/snapshot-<id>.json` |
| rclone session (port and password, mode 600) | `~/Library/Application Support/drivecraft/rclone-session.json` |
| rclone accounts (mode 600) | `~/Library/Application Support/drivecraft/rclone.conf` |
| SSH key of each SFTP account (mode 600) | `~/Library/Application Support/drivecraft/ssh-key-<id>` |
| File lists of bisync | `~/Library/Application Support/drivecraft/rclone/bisync/` |
| Window size and position | `~/Library/Application Support/io.github.fballiano.drivecraft/` |

The settings folder has mode 700: only your user can open it.

On Windows, the settings are in `%APPDATA%\drivecraft`, and the file lists of bisync are in `%LOCALAPPDATA%\drivecraft\rclone\bisync`. On Linux, the settings are in `~/.config/drivecraft`, and the file lists of bisync are in `~/.local/share/drivecraft/rclone/bisync`. In a Flatpak, both folders are in `~/.var/app/io.github.fballiano.drivecraft`. DriveCraft gives bisync this folder, so it does not share the cache folder of your own rclone. Older versions used the cache folder of rclone. At the first start, DriveCraft moves the file lists of its accounts from there, so no full resync is necessary.

`<id>` is the rclone remote of the account: `onedrive`, `onedrive-2`, and so on. Settings from a version with one account change to the new format at the first start. The files of that account get the new names, so no full resync is necessary.

## Providers

For most providers, you sign in on their website, in your browser, so DriveCraft never sees your password. For OneDrive and kDrive, DriveCraft finds your drives after the sign-in. If your account has more than one drive, you choose the drive for this computer. For OneDrive, your own OneDrive is first. To sync one more drive, add the account again.
The two-way sync needs modification times or hashes. Each provider except MEGA has them.

**iCloud Drive:** you type your Apple ID and your password in DriveCraft, then the code that Apple shows on your devices. DriveCraft gives the password to rclone for the sign-in only, and then removes it. Apple ends the sign-in after 30 days or earlier. Then DriveCraft asks you to sign in again. DriveCraft replaces the iCloud app on Windows: uninstall it first. On macOS, turn off iCloud Drive in **System Settings > Apple Account > iCloud**, else the same files sync twice.
With Advanced Data Protection, your iPhone asks one time for access to your iCloud data on the web: select "Allow". iCloud gives macOS packages (for example GarageBand and Logic projects) only as archives, so DriveCraft skips them and they stay in iCloud. rclone cannot read the storage use of iCloud, so DriveCraft asks Apple for it with the saved session.

**MEGA:** you type your email, your password, and the two-factor code if your account uses one. DriveCraft gives them to rclone for the sign-in only, and then removes them.
rclone cannot set the modification time of a file on MEGA, so the two-way sync cannot find the newer version. For MEGA, this computer has priority:

- A full sync (the first sync, **Full resync**) keeps the copy on this computer when a file is different on the two sides.
- When a file changed on the two sides between two syncs, DriveCraft keeps both versions as conflict copies. **Overview** asks you to choose the version to keep.
- DriveCraft finds new, deleted, and changed files on MEGA, but not an online change that keeps the same file size.
- Fewer safety checks work with MEGA than with other clouds. For example, a file that you deleted can come back when MEGA is busy. Keep a backup of your files.
- A free MEGA account can transfer only a limited amount in some hours. When the limit is used up, the sync stops with a message, and continues at a later sync.

**Nextcloud:** you type the address of your server, for example `cloud.example.com`. DriveCraft opens the login page of your server in your browser. Sign in there (with two-factor authentication or single sign-on, if your server uses them), and approve DriveCraft. Your server then gives DriveCraft an app password for this device. DriveCraft never sees your Nextcloud password.

- DriveCraft keeps the app password in the rclone file, because rclone needs it for each request. In Nextcloud, **Settings > Security > Devices & sessions** shows the device "DriveCraft". Remove it there to stop the access, for example after you sign out of the account in DriveCraft.
- When the app password stops working, DriveCraft asks you to sign in again. You must sign in with the same Nextcloud account: DriveCraft refuses a different user.
- The address must start with `https://`. DriveCraft adds it when you type only the server name.
- DriveCraft trusts the same certificates as your system. A server with a self-signed certificate, or with a certificate from your own certificate authority, works when you install that certificate on your system. DriveCraft has no option to accept a certificate that your system does not trust, because with such an option, other people on the network can read the app password.
- DriveCraft ignores the "remote wipe" of Nextcloud, and never deletes your local files because of it. After a remote wipe, sign out of the account in DriveCraft.
- DriveCraft syncs Nextcloud at the interval, like the other providers. It does not use the push notifications of Nextcloud (`notify_push`).

**SFTP server:** you type the address of the server (add the port if it is not 22, for example `sftp.example.com:2222`), your user name, your password, and the folder to sync.

A Hetzner Storage Box is an SFTP server. Type its address (for example `u123456.your-storagebox.de`) and its user name. First, turn on "SSH support" and "External reachability" for the Storage Box in the Hetzner Console (**Change settings**). DriveCraft finds the Storage Box from the address, and uses port 23.

- DriveCraft makes an SSH key (ed25519) for this computer, and uses your password one time to add the public key to `.ssh/authorized_keys` on the server. The other lines of that file do not change. Then DriveCraft deletes the password, and rclone signs in with the key. The server must accept a sign-in with a password and with a key.
- The key is only for this computer. Its comment is `drivecraft@<name of this computer>`. To stop the access of this computer, remove that line from `.ssh/authorized_keys` on the server. Then DriveCraft asks you to sign in again.
- At the first connection, DriveCraft keeps the key of the server, and shows its fingerprint in Activity. When the server later shows a different key, DriveCraft does not connect. Somebody can be between your computer and the server: ask the administrator of the server. To accept a new key of the server, sign out of the account and add it again.
- When you sign out, DriveCraft removes its key from `.ssh/authorized_keys` on the server (only the lines with that key), and deletes the key on this computer. If DriveCraft cannot connect to the server, it shows an error. Then remove the line that ends with `drivecraft@<name of this computer>` from `.ssh/authorized_keys` yourself.
- DriveCraft syncs one folder on the server, never your whole home folder. Type a folder in your home folder (for example `Documents/Work`; the default is `DriveCraft`), or a full path that starts with `/`. If the folder does not exist, DriveCraft makes it at the sign-in. You cannot change the folder later: sign out and add the account again. The `.ssh` folder and the snapshot folder `.zfs` of a Storage Box never sync.
- rclone sets the modification times on the server, so the newer version wins, as for the other providers. The storage use shows only if the server allows the `df` command.
- On a Storage Box, DriveCraft does not compare hashes after each upload (Hetzner reports checksum errors at its limit of 10 connections), and uses fewer connections.
- A Synology NAS is an SFTP server too: turn on SFTP in DSM (**Control Panel > File Services > FTP > SFTP**). On some servers, for example a Synology NAS with an administrator account, the SSH shell shows other paths than SFTP. Then rclone cannot read the hashes of the files, and each upload fails. At the sign-in, DriveCraft uploads a test file, compares its hash, and deletes it. If the hash is not correct, DriveCraft does not compare hashes after each upload, and shows a message in Activity.

**SMB network share:** a shared folder of a NAS, a Windows computer, or a Samba server. You type the address of the server (add the port if it is not 445), the share, a user name, and a password.

- The account syncs the share, or a folder in it (`share/folder`). Both must exist: DriveCraft does not make them. You cannot change them later: sign out and add the account again.
- For a user of a Windows domain, type `DOMAIN\user`.
- The server asks for the password at each connection, so DriveCraft keeps it in the rclone file. **Make a separate user for DriveCraft on your server**, with access to this share only. To stop the access of DriveCraft, remove that user.
- When the server does not accept the password any more, DriveCraft stops the sync of the account and asks you to sign in again. The server, the share, and the user stay the same.
- Use SMB only in your own network or through a VPN. By default, the connection has no encryption, so other people in the network can read your files, and possibly change them. When the server requires encryption, the connection has it.
- If a name such as `nas.local` does not work, type the IP address of the server.
- When the server is not there, for example when you are away from home, the sync stops with an error. The next sync tries again.
- The recycle bin, the snapshots, and the system folders of the server do not sync, for example `#recycle` and `System Volume Information`. This applies only to the first level of the share, or of the folder that you typed.
- rclone sets the modification times on the server, so the newer version wins, as for the other providers. SMB has no hashes.
- DriveCraft is tested with Samba and with Windows, but not yet with a real NAS. Tell us in an [issue](https://github.com/fballiano/drivecraft/issues) if something does not work.

**S3 storage:** storage that works with the S3 protocol, for example Amazon S3, Cloudflare R2, Backblaze B2, Wasabi, Hetzner Object Storage, Synology C2 Object Storage, or MinIO.

- You type the server address (for example `s3.eu-central-1.amazonaws.com`), the region if your provider needs it, the bucket, and an access key (the access key ID and the secret access key). The account syncs the bucket, or a folder in it (`bucket/folder`).
- The bucket must exist. DriveCraft does not make buckets. At the sign-in, DriveCraft reads the bucket, and tells you if the key, the bucket, or the region is not correct.
- S3 has no sign-in session, so rclone needs the keys for each sync. DriveCraft keeps them in the rclone file. Give DriveCraft a key that can access only this bucket, if your provider can do that.
- When the key stops working (deleted, turned off, or without access to the bucket), DriveCraft shows "The access key does not work" and asks you to sign in again. Then you type a new key. The server and the bucket stay the same.
- S3 has no real folders: a folder exists while it has files. The folder list shows only folders with files.
- S3 has no storage limit, so DriveCraft shows no storage use.
- The address must start with `https://`. DriveCraft adds it when you type only the server name. Plain `http://` is accepted only for a server on this computer (`localhost`), for example a test MinIO server.

**pixeldrain:** DriveCraft syncs the filesystem of pixeldrain, not the free file sharing. The filesystem needs the Prepaid plan or a Pro subscription.

- Make an API key on [pixeldrain.com/user/api_keys](https://pixeldrain.com/user/api_keys), and paste it in DriveCraft. **Make an API key** in the form opens that page.
- pixeldrain has no sign-in session, so rclone needs the API key for each sync. DriveCraft keeps it in the rclone file. To stop the access of DriveCraft, delete the key on the website.
- When the key stops working, DriveCraft shows "The API key does not work" and asks you to sign in again with a new key. The new key must be of the same pixeldrain user: DriveCraft refuses a key of a different user. To sync a different user, add a new account.
- rclone sets the modification times on pixeldrain, so the newer version wins, as for the other providers.
- pixeldrain is new in DriveCraft, and nobody has tested it with a real account yet. Tell us in an [issue](https://github.com/fballiano/drivecraft/issues) if something does not work.

**Koofr:** you type the email of your Koofr account and an app password.

- Make an app password on [app.koofr.net](https://app.koofr.net/app/admin/preferences/password), and paste it in DriveCraft. **Make an app password** in the form opens that page. Do not use the password of your Koofr account.
- Koofr has no sign-in session, so rclone needs the app password for each sync. DriveCraft keeps it in the rclone file. To stop the access of DriveCraft, revoke the app password on the website.
- When the app password stops working, DriveCraft shows "The app password does not work" and asks you to sign in again with a new one. The email stays the same. To sync a different user, add a new account.
- Koofr does not let apps download some file types that can be dangerous, for example `.exe`, `.bat`, `.jar`, `.apk`, `.html`, and `.bin`. It looks only at the name of the file. DriveCraft skips such an online file, shows a message in Activity, and syncs the other files. A file of these types on this computer still uploads, and a delete still goes online, but another computer cannot download the file. To sync it, put it in a zip file.
- When such a file is on this computer and changes online, DriveCraft cannot get the new version. It then skips the file, keeps both versions, and shows a message. To sync the file again, rename it on this computer, or delete it in Koofr. DriveCraft does the same when the two names have a different letter case, for example `Page.html` and `page.html`. A folder with such a file stays on this computer when you switch it off, until you move the file. A sign-out that moves the folder to the Trash also stops until you move the file.
- **Keep only online** keeps files of these types on this computer, because DriveCraft could not download them again.
- DriveCraft syncs the storage of Koofr, not the other clouds that you connected to Koofr.

## Google Drive

DriveCraft signs in to Google Drive with a Google app of your own. You make the app one time, in approximately 10 minutes. Google does not review it, because only you use it. When you click **Add account > Google Drive**, DriveCraft shows these steps, each with a link to its page in Google Cloud.

1. Make a new project in [Google Cloud](https://console.cloud.google.com/projectcreate), for example "DriveCraft".
2. Select the new project at the top of the page. Then enable the [Google Drive API](https://console.cloud.google.com/apis/library/drive.googleapis.com).
3. Start the [Google Auth Platform](https://console.cloud.google.com/auth/overview). Type an app name and your email, and select "External" as the audience.
4. On [Data Access](https://console.cloud.google.com/auth/scopes), add the scope `https://www.googleapis.com/auth/drive`, and save.
5. On [Audience](https://console.cloud.google.com/auth/audience), publish the app. If you do not publish it, Google ends the sign-in after 7 days. If you cannot publish it, go to **Branding**, and type an address for **Application home page** and **Application privacy policy link** first.
6. [Make an OAuth client](https://console.cloud.google.com/auth/clients/create) of the type "Desktop app". Copy its client ID and its client secret.
7. Paste them in DriveCraft, and click **Sign in**. Google shows that it did not verify the app: this is correct, because you made it. Click **Advanced**, then the name of your app, and allow the access.

The links open the project that is selected at the top of the Google Cloud page. Make sure that it is your new project.

- DriveCraft syncs "My Drive". Shared drives and the files in "Shared with me" do not sync.
- Google Docs, Sheets, and Slides stay only online. A local copy of them is not safe in a two-way sync.
- When Google ends the sign-in, DriveCraft asks you to sign in again. If you deleted your Google app, make a new app, and type its client ID and client secret in **Sign in again**. To keep your app, leave the two fields empty.

## Star history

<a href="https://www.star-history.com/?repos=fballiano%2Fdrivecraft&type=date&legend=top-left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=fballiano/drivecraft&type=date&theme=dark&legend=top-left" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=fballiano/drivecraft&type=date&legend=top-left" />
    <img alt="The star history chart of DriveCraft" src="https://api.star-history.com/svg?repos=fballiano/drivecraft&type=date&legend=top-left" />
  </picture>
</a>
