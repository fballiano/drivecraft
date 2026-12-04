# Attribution

DriveCraft's own code and art are MIT OR Apache-2.0.
These files and values come from other projects:

| What | Where in DriveCraft | Source | License |
|---|---|---|---|
| Inter 4.1 (UI font: Regular, Medium, SemiBold) | `crates/app/assets/fonts/` | <https://github.com/rsms/inter> | SIL OFL 1.1, `crates/app/assets/fonts/OFL-Inter.txt` |
| Lucide icons 1.75.0 (icon font and cloud SVGs) | `crates/app/assets/icons/` | <https://github.com/lucide-icons/lucide> (`lucide-static`) | ISC, `crates/app/assets/icons/LICENSE-lucide.txt` |
| Studio theme palette (dark and light) | `crates/app/src/theme.rs` | PhotoCraft, `crates/ui-egui/src/theme.rs`, <https://github.com/storytold/photocraft> | MIT OR Apache-2.0 |
| craft-i18n (translation lookup, plural forms, number formats, and its CLDR data); the catalog format of `i18n/*.tsv` | the `craft-i18n` crate | <https://github.com/storytold/craft-libs>, `crates/i18n`; format: <https://github.com/storytold/craft-i18n> | MIT OR Apache-2.0; the CLDR data is under the Unicode License v3 |
| rclone (bundled binary, downloaded at build time) | next to the DriveCraft binary | <https://rclone.org> | MIT, `licenses/rclone.txt` |
| libxkbcommon and libxkbcommon-x11 (only in the AppImage, copied from the Ubuntu build system) | `usr/lib` of the AppImage | <https://xkbcommon.org> | MIT, `usr/share/licenses/drivecraft/libxkbcommon.txt` |
| libxcb-xkb (only in the AppImage, copied from the Ubuntu build system) | `usr/lib` of the AppImage | <https://xcb.freedesktop.org> | MIT (X11), `usr/share/licenses/drivecraft/libxcb.txt` |
