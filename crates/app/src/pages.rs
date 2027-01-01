//! The screens of DriveCraft.
//!
//! The sidebar has the pages for all accounts (Overview, Activity, Settings),
//! then one row for each account. An account page has two tabs: Folders and
//! Account.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use drivecraft_core::i18n::{self, t, tc, tf, tn, tnf};
use drivecraft_core::{
    Account, ChangeKind, Command, KeepState, MAX_SPEED_LIMIT_KIB, SignIn, SignInStep, Step,
    Transfer, available_providers, provider, provider_label,
};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Layout, Margin, Rect,
    RichText, ScrollArea, Sense, Stroke, Ui, pos2, vec2,
};

use crate::about::AboutTab;
use crate::bidi;
use crate::theme::{RADIUS, RADIUS_LG, Tokens, icon_font, medium, regular, semibold};
use crate::widgets::{self, card, card_title, list_card, page_header, primary, secondary};
use crate::{
    AccountTab, App, Appearance, DirNode, Entry, EntryKind, FolderFor, KeysForm, Page,
    PasswordForm, SignOut, Status, Syncing, Tree, dirs_home, file_manager_name, icons,
    open_in_file_manager,
};

// ---------------------------------------------------------------- layout

pub fn main_layout(app: &mut App, ui: &mut Ui) {
    let tk = Tokens::of(ui);
    bidi::sidebar("sidebar", ui)
        .exact_size(232.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(tk.dock).inner_margin(Margin {
            left: 14,
            right: 14,
            top: 18,
            bottom: 16,
        }))
        .show(ui, |ui| bidi::page(ui, |ui| sidebar(app, ui)));
    egui::CentralPanel::default()
        .frame(Frame::new().fill(tk.chrome).inner_margin(Margin {
            left: 32,
            right: 32,
            top: 26,
            bottom: 20,
        }))
        .show(ui, |ui| {
            bidi::page(ui, |ui| match app.page.clone() {
                Page::Overview => overview(app, ui),
                Page::Activity => activity(app, ui),
                Page::Settings => settings(app, ui),
                Page::Account(id) => match app.account(&id).cloned() {
                    Some(account) => account_page(app, ui, &account),
                    None => overview(app, ui),
                },
                Page::AddAccount => add_account(app, ui),
            })
        });
}

fn sidebar(app: &mut App, ui: &mut Ui) {
    let tk = Tokens::of(ui);
    ui.horizontal(|ui| {
        let icon = app.app_icon(ui.ctx());
        ui.add(egui::Image::new(&icon).fit_to_exact_size(vec2(30.0, 30.0)));
        ui.add_space(2.0);
        ui.label(widgets::wordmark(
            "DriveCraft",
            semibold(16.0),
            tk.text,
            tk.craft,
        ));
    });
    ui.add_space(22.0);
    ui.spacing_mut().item_spacing.y = 2.0;
    for (page, icon, label) in [
        (Page::Overview, icons::HOUSE, t("Overview")),
        (Page::Activity, icons::ACTIVITY, t("Activity")),
        (Page::Settings, icons::SETTINGS, t("Settings")),
    ] {
        if widgets::nav_item(ui, icon, label, app.page == page).clicked() {
            app.page = page;
        }
    }

    ui.add_space(22.0);
    ui.horizontal(|ui| {
        ui.add_space(14.0);
        ui.label(
            RichText::new(t("Accounts").to_uppercase())
                .font(medium(10.5))
                .color(tk.text_faint),
        );
    });
    ui.add_space(4.0);
    ScrollArea::vertical()
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let accounts: Vec<Account> = app.accounts().to_vec();
            for a in &accounts {
                let dot = status_color(tk, &app.account_status(&a.id));
                let selected = app.page == Page::Account(a.id.clone());
                let storage = app.storage.get(&a.id).copied();
                if widgets::account_item(ui, &a.name, dot, storage, selected).clicked() {
                    app.page = Page::Account(a.id.clone());
                }
            }
            if widgets::nav_item(
                ui,
                icons::PLUS,
                t("Add account"),
                app.page == Page::AddAccount,
            )
            .clicked()
            {
                app.page = Page::AddAccount;
            }
        });
}

/// The color of the status dot of an account.
fn status_color(tk: &Tokens, status: &Status) -> Color32 {
    match status {
        Status::Starting => tk.text_faint,
        Status::Syncing { .. } => tk.accent,
        Status::Error(_) => tk.danger,
        Status::ChooseFolders => tk.warning,
        Status::SignIn => tk.danger,
        Status::UpToDate => tk.success,
    }
}

/// A short status text for an account.
fn status_text(app: &App, id: &str, status: &Status) -> String {
    match status {
        Status::Starting => t("Starting…").into(),
        Status::Syncing { text, .. } => tf("Syncing · {status}", &[("status", text)]),
        Status::UpToDate | Status::Error(_) if app.sync_waiting.contains(id) => {
            t("The sync starts after the sync that runs now.").into()
        }
        Status::Error(e) => e.clone(),
        Status::ChooseFolders => t("Choose the folders for this computer.").into(),
        Status::SignIn => t("Sign in again. The sync waits.").into(),
        Status::UpToDate => match app.last_sync.get(id) {
            Some(time) => tf("Up to date · last sync at {time}", &[("time", time)]),
            None => t("Waiting for the first sync.").into(),
        },
    }
}

// ---------------------------------------------------------------- overview

fn overview(app: &mut App, ui: &mut Ui) {
    let tk = Tokens::of(ui);
    let status = app.status();
    let theme_icon = match app.appearance {
        Appearance::System => icons::SUN_MOON,
        Appearance::Light => icons::SUN,
        Appearance::Dark => icons::MOON,
    };
    page_header(
        ui,
        t("Overview"),
        t("Your accounts on this computer."),
        |ui| {
            if widgets::icon_button(ui, theme_icon, t("Change the appearance")).clicked() {
                let next = match app.appearance {
                    Appearance::System => Appearance::Light,
                    Appearance::Light => Appearance::Dark,
                    Appearance::Dark => Appearance::System,
                };
                app.set_appearance(ui.ctx(), next);
            }
        },
    );

    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        status_card(app, ui, &status);
        ui.add_space(14.0);
        if !app.downloads.is_empty() {
            downloads_card(app, ui);
            ui.add_space(14.0);
        }
        if app.update.is_some() {
            update_card(app, ui);
            ui.add_space(14.0);
        }

        let accounts: Vec<Account> = app.accounts().to_vec();
        for a in &accounts {
            let names = app.new_folders.get(&a.id).cloned().unwrap_or_default();
            if !names.is_empty() {
                new_folders_card(app, ui, a, &names);
                ui.add_space(14.0);
            }
            if !a.pending_deletes.is_empty() {
                deletes_card(app, ui, a);
                ui.add_space(14.0);
            }
            if !a.pending_changes.is_empty() {
                changes_card(app, ui, a);
                ui.add_space(14.0);
            }
            if !a.stopped_changes.is_empty() {
                stopped_card(app, ui, a);
                ui.add_space(14.0);
            }
            if !a.conflicts.is_empty() {
                conflicts_card(app, ui, a);
                ui.add_space(14.0);
            }
        }
        if let Some(a) = app
            .conflicts_open
            .as_ref()
            .and_then(|id| accounts.iter().find(|a| &a.id == id))
        {
            conflicts_dialog(app, ui, a);
        }

        accounts_card(app, ui, &accounts);
        ui.add_space(14.0);

        // Recent activity.
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(icons::ACTIVITY)
                        .font(icon_font(16.0))
                        .color(tk.icon),
                );
                ui.label(
                    RichText::new(t("Recent activity"))
                        .font(semibold(14.0))
                        .color(tk.text),
                );
                ui.with_layout(bidi::end_layout(ui, Align::Center), |ui| {
                    if widgets::link(ui, t("View all")).clicked() {
                        app.page = Page::Activity;
                    }
                });
            });
            ui.add_space(4.0);
            if app.activity.is_empty() {
                ui.label(
                    RichText::new(t("Nothing yet."))
                        .font(regular(12.5))
                        .color(tk.text_faint),
                );
            }
            let names = account_names(app);
            for entry in app.activity.iter().take(4) {
                activity_row(ui, entry, &names);
            }
        });
    });
}

/// A newer release of DriveCraft. DriveCraft does not install it itself:
/// the user downloads it from the release page.
fn update_card(app: &mut App, ui: &mut Ui) {
    let Some(update) = app.update.clone() else {
        return;
    };
    card(ui, |ui| {
        widgets::text_and_actions(
            ui,
            Align::Center,
            |ui| {
                card_title(
                    ui,
                    icons::DOWNLOAD,
                    &tf(
                        "DriveCraft {version} is available",
                        &[("version", &update.version)],
                    ),
                    Some(&tf(
                        "You have version {version}. Download the new version and install it \
                         as the first time. Your accounts and settings stay.",
                        &[("version", drivecraft_core::update::CURRENT)],
                    )),
                );
            },
            |ui, ()| {
                if secondary(ui, true, t("Not now")).clicked() {
                    app.update = None;
                }
                if primary(ui, true, &format!("{}  {}", icons::DOWNLOAD, t("Download"))).clicked() {
                    crate::open_url(&update.url);
                }
            },
        );
    });
}

/// The status of the app: the running sync, or the first problem.
fn status_card(app: &mut App, ui: &mut Ui, status: &Status) {
    let tk = Tokens::of(ui);
    // The account that the status is about, if it is about one account.
    let about = match status {
        Status::Syncing { .. } => app.syncing.as_ref().map(|s| s.account.clone()),
        Status::Error(_) => app
            .accounts()
            .iter()
            .find(|a| app.errors.contains_key(&a.id))
            .map(|a| a.id.clone()),
        Status::ChooseFolders => app
            .accounts()
            .iter()
            .find(|a| a.awaiting_selection)
            .map(|a| a.id.clone()),
        Status::SignIn => app
            .accounts()
            .iter()
            .find(|a| a.needs_sign_in)
            .map(|a| a.id.clone()),
        _ => None,
    };
    let about_account = about.as_deref().and_then(|id| app.account(id)).cloned();
    let about_name = about.as_deref().map(|id| app.account_name(id));
    card(ui, |ui| {
        // Top-aligned: the text block starts at the top of the icon.
        ui.horizontal_top(|ui| {
            let (icon, fg, bg, title, subtitle) = match status {
                Status::Starting => (
                    icons::CLOUD,
                    tk.icon,
                    tk.field,
                    t("Starting…").to_string(),
                    String::new(),
                ),
                Status::Syncing { text, .. } => (
                    icons::CLOUD,
                    tk.accent,
                    tk.accent_soft,
                    tf(
                        "Syncing {name}",
                        &[("name", &about_name.clone().unwrap_or_default())],
                    ),
                    text.clone(),
                ),
                Status::Error(e) => (
                    icons::CLOUD_ALERT,
                    tk.danger,
                    tk.danger_soft,
                    tf(
                        "Sync problem in {name}",
                        &[("name", &about_name.clone().unwrap_or_default())],
                    ),
                    e.clone(),
                ),
                Status::ChooseFolders => (
                    icons::FOLDER,
                    tk.accent,
                    tk.accent_soft,
                    tf(
                        "Choose the folders of {name}",
                        &[("name", &about_name.clone().unwrap_or_default())],
                    ),
                    t("Its first sync starts after you choose the folders for this computer.")
                        .into(),
                ),
                Status::SignIn => (
                    icons::CLOUD_ALERT,
                    tk.danger,
                    tk.danger_soft,
                    tf(
                        "Sign in to {name} again",
                        &[("name", &about_name.clone().unwrap_or_default())],
                    ),
                    match about_account
                        .as_ref()
                        .and_then(|a| key_does_not_work(&a.provider))
                    {
                        Some(text) => text.into(),
                        None => tf(
                            "{provider} ended the sign-in. The sync of this account waits until \
                             you sign in again.",
                            &[(
                                "provider",
                                about_account
                                    .as_ref()
                                    // Always an account: its provider ended the sign-in.
                                    .map_or("", |a| provider_label(&a.provider)),
                            )],
                        ),
                    },
                ),
                Status::UpToDate => (
                    icons::CLOUD_CHECK,
                    tk.success,
                    tk.success_soft,
                    t("Up to date").into(),
                    match app.accounts().len() {
                        1 => t("Your account is in sync.").into(),
                        n => tn(
                            n,
                            "All {n} account is in sync.",
                            "All {n} accounts are in sync.",
                        ),
                    },
                ),
            };
            if matches!(status, Status::Syncing { .. }) {
                let (rect, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
                ui.painter().circle_filled(rect.center(), 28.0, bg);
                let spinner = Rect::from_center_size(rect.center(), vec2(24.0, 24.0));
                egui::Spinner::new()
                    .size(24.0)
                    .color(fg)
                    .paint_at(ui, spinner);
            } else {
                widgets::icon_circle(ui, icon, 56.0, fg, bg);
            }
            ui.add_space(8.0);
            widgets::text_and_actions(
                ui,
                Align::Center,
                |ui| {
                    ui.add_space(6.0);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(RichText::new(title).font(semibold(18.0)).color(tk.text));
                    ui.add(
                        egui::Label::new(
                            RichText::new(subtitle)
                                .font(regular(13.0))
                                .color(tk.text_dim),
                        )
                        .wrap(),
                    );
                },
                |ui, ()| {
                    if *status == Status::SignIn {
                        if primary(ui, app.sign_in.is_idle(), t("Sign in again")).clicked()
                            && let Some(a) = &about_account
                        {
                            start_sign_in_again(app, a);
                        }
                        return;
                    }
                    if *status == Status::ChooseFolders {
                        if primary(
                            ui,
                            true,
                            &format!("{}  {}", icons::FOLDER, t("Choose folders")),
                        )
                        .clicked()
                            && let Some(id) = &about
                        {
                            app.page = Page::Account(id.clone());
                            app.account_tab = AccountTab::Folders;
                        }
                        return;
                    }
                    let syncing = matches!(status, Status::Syncing { .. });
                    if primary(
                        ui,
                        !syncing,
                        &format!("{}  {}", icons::REFRESH, t("Sync now")),
                    )
                    .clicked()
                    {
                        app.engine.send(Command::SyncNow);
                    }
                },
            );
        });
        if let Status::Syncing { fraction, .. } = status {
            ui.add_space(10.0);
            widgets::progress(ui, *fraction);
        }
    });
}

/// True when "Sync now" of one account can start a sync: the account does
/// not sync or wait already, and it needs no sign-in or folder choice.
fn can_sync_now(app: &App, status: &Status, id: &str) -> bool {
    matches!(status, Status::UpToDate | Status::Error(_)) && !app.sync_waiting.contains(id)
}

/// One row for each account: its status, its folder, and shortcuts.
fn accounts_card(app: &mut App, ui: &mut Ui, accounts: &[Account]) {
    let tk = Tokens::of(ui);
    card(ui, |ui| {
        card_title(ui, icons::LAPTOP, t("Accounts on this computer"), None);
        ui.add_space(4.0);
        let n = accounts.len();
        for (i, a) in accounts.iter().enumerate() {
            let status = app.account_status(&a.id);
            let line = status_text(app, &a.id, &status);
            widgets::text_and_actions(
                ui,
                Align::Center,
                |ui| {
                    ui.horizontal(|ui| {
                        ui.set_min_height(52.0);
                        let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                        ui.painter()
                            .circle_filled(rect.center(), 4.0, status_color(tk, &status));
                        ui.add_space(4.0);
                        bidi::column(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(
                                RichText::new(format!(
                                    "{} · {}",
                                    a.name,
                                    provider_label(&a.provider)
                                ))
                                .font(medium(13.5))
                                .color(tk.text),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&line).font(regular(12.0)).color(tk.text_dim),
                                )
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(short_path(&a.local_dir))
                                        .font(egui::FontId::monospace(11.0))
                                        .color(tk.text_faint),
                                )
                                .truncate(),
                            );
                        });
                    });
                },
                |ui, ()| {
                    if secondary(ui, true, t("Folders")).clicked() {
                        app.page = Page::Account(a.id.clone());
                        app.account_tab = AccountTab::Folders;
                    }
                    if secondary(ui, true, &format!("{}  {}", icons::FOLDER_OPEN, t("Open")))
                        .on_hover_text(tf("Open in {app}", &[("app", file_manager_name())]))
                        .clicked()
                    {
                        let _ = std::fs::create_dir_all(&a.local_dir);
                        open_in_file_manager(&a.local_dir);
                    }
                    if secondary(
                        ui,
                        can_sync_now(app, &status, &a.id),
                        &format!("{}  {}", icons::REFRESH, t("Sync now")),
                    )
                    .on_hover_text(t("Sync only this account now"))
                    .clicked()
                    {
                        app.sync_account(&a.id);
                    }
                },
            );
            if i + 1 < n {
                widgets::separator(ui);
            }
        }
    });
}

/// Asks for each new local folder of an account if it syncs or stays only
/// on this computer.
fn new_folders_card(app: &mut App, ui: &mut Ui, account: &Account, names: &[String]) {
    let tk = Tokens::of(ui);
    let mut commands = Vec::new();
    card(ui, |ui| {
        let title = tnf(
            names.len(),
            "{n} new folder in {name}",
            "{n} new folders in {name}",
            &[("name", &account.name)],
        );
        card_title(
            ui,
            icons::FOLDER_PLUS,
            &title,
            Some(&tf(
                "You made these folders in {folder}. They do not sync yet. \
                 Select \"Sync\" to upload a folder to {provider}.",
                &[
                    ("folder", &short_path(&account.local_dir)),
                    ("provider", provider_label(&account.provider)),
                ],
            )),
        );
        ui.add_space(6.0);
        let n = names.len();
        for (i, name) in names.iter().enumerate() {
            widgets::text_and_actions(
                ui,
                Align::Center,
                |ui| {
                    ui.horizontal(|ui| {
                        ui.set_min_height(40.0);
                        ui.label(
                            RichText::new(icons::FOLDER)
                                .font(icon_font(16.0))
                                .color(tk.icon),
                        );
                        ui.add(
                            egui::Label::new(RichText::new(name).font(medium(13.5)).color(tk.text))
                                .truncate(),
                        );
                    });
                },
                |ui, ()| {
                    if primary(ui, true, &format!("{}  {}", icons::UPLOAD, t("Sync")))
                        .on_hover_text(t("Upload this folder and keep it in sync"))
                        .clicked()
                    {
                        commands.push(Command::SetKeep {
                            account: account.id.clone(),
                            path: name.clone(),
                            keep: true,
                        });
                    }
                    if secondary(ui, true, t("Do not sync"))
                        .on_hover_text(t("Keep this folder only on this computer"))
                        .clicked()
                    {
                        commands.push(Command::KeepLocalOnly {
                            account: account.id.clone(),
                            name: name.clone(),
                        });
                    }
                },
            );
            if i + 1 < n {
                widgets::separator(ui);
            }
        }
    });
    for c in commands {
        app.engine.send(c);
    }
}

/// The placeholders that download now. When a download ends, the file
/// opens with its default program.
fn downloads_card(app: &App, ui: &mut Ui) {
    let tk = Tokens::of(ui);
    card(ui, |ui| {
        let title = tn(
            app.downloads.len(),
            "Downloading {n} file",
            "Downloading {n} files",
        );
        card_title(
            ui,
            icons::DOWNLOAD,
            &title,
            Some(t("The file opens when the download is complete.")),
        );
        for d in &app.downloads {
            ui.add_space(8.0);
            let name = d.path.rsplit('/').next().unwrap_or(&d.path);
            let size = match d.total {
                Some(total) => tf(
                    "{done} of {total}",
                    &[
                        ("done", &i18n::bytes(d.done)),
                        ("total", &i18n::bytes(total)),
                    ],
                ),
                None => i18n::bytes(d.done),
            };
            widgets::text_and_actions(
                ui,
                Align::Center,
                |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(name).font(medium(13.0)).color(tk.text))
                            .truncate(),
                    );
                },
                |ui, ()| {
                    ui.label(RichText::new(size).font(regular(12.5)).color(tk.text_dim));
                },
            );
            ui.add_space(4.0);
            let fraction = d
                .total
                .map(|total| (d.done as f64 / total.max(1) as f64).clamp(0.0, 1.0) as f32);
            widgets::progress(ui, fraction);
        }
    });
}

/// The first paths of a question, and the number of the other ones.
fn path_list<'a>(ui: &mut Ui, paths: impl ExactSizeIterator<Item = &'a String>) {
    let tk = Tokens::of(ui);
    let count = paths.len();
    for path in paths.take(5) {
        let text = RichText::new(path.as_str())
            .font(regular(13.0))
            .color(tk.text);
        ui.add(egui::Label::new(text).truncate());
    }
    if count > 5 {
        ui.label(
            RichText::new(tn(count - 5, "and {n} more", "and {n} more"))
                .font(regular(13.0))
                .color(tk.text_dim),
        );
    }
}

/// Many files on demand that changed at the same time
/// (`Account::pending_changes`).
fn changes_card(app: &mut App, ui: &mut Ui, account: &Account) {
    let text = t(
        "If you made these changes, sync them. If not, a program can have damaged your files: \
         look at them first. New files and all other files sync as usual.",
    );
    if many_changes_card(ui, account, account.pending_changes.iter(), text) {
        app.engine.send(Command::ConfirmChanges {
            account: account.id.clone(),
            paths: account.pending_changes.clone(),
        });
    }
}

/// Many changes in the folders that are on, which stopped the sync
/// (`Account::stopped_changes`).
fn stopped_card(app: &mut App, ui: &mut Ui, account: &Account) {
    let text = t(
        "If you made these changes, sync them. If not, a program can have damaged your files: \
         look at them first. This account does not sync until you answer.",
    );
    if many_changes_card(ui, account, account.stopped_changes.keys(), text) {
        app.engine.send(Command::SyncStopped {
            account: account.id.clone(),
            changes: account.stopped_changes.clone(),
        });
    }
}

/// The question about many changes. True when the user wants to sync them.
fn many_changes_card<'a>(
    ui: &mut Ui,
    account: &Account,
    paths: impl ExactSizeIterator<Item = &'a String>,
    text: &str,
) -> bool {
    let mut sync = false;
    card(ui, |ui| {
        let title = tnf(
            paths.len(),
            "{n} of your files was changed or deleted at the same time in {name}",
            "{n} of your files were changed or deleted at the same time in {name}",
            &[("name", &account.name)],
        );
        card_title(ui, icons::TRIANGLE_ALERT, &title, Some(text));
        ui.add_space(6.0);
        path_list(ui, paths);
        ui.add_space(8.0);
        sync = widgets::danger(ui, true, t("I made these changes: sync them")).clicked();
    });
    sync
}

/// The files that the user deleted, whose online delete waits for an answer
/// (`Account::pending_deletes`).
fn deletes_card(app: &mut App, ui: &mut Ui, account: &Account) {
    let mut answer = None;
    card(ui, |ui| {
        let title = tnf(
            account.pending_deletes.len(),
            "{n} item deleted in {name}",
            "{n} items deleted in {name}",
            &[("name", &account.name)],
        );
        let backend = drivecraft_core::provider(&account.provider).map_or("", |p| p.backend);
        let text = if drivecraft_core::ondemand::has_online_trash(backend) {
            tf(
                "The files are still online. Do you want to delete them online too? \
                 {provider} keeps deleted files in its trash for some days.",
                &[("provider", provider_label(&account.provider))],
            )
        } else {
            tf(
                "The files are still online. Do you want to delete them online too? \
                 {provider} has no trash: you cannot get the files back.",
                &[("provider", provider_label(&account.provider))],
            )
        };
        card_title(ui, icons::TRASH, &title, Some(&text));
        ui.add_space(6.0);
        path_list(ui, account.pending_deletes.iter());
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if widgets::danger(ui, true, t("Delete online")).clicked() {
                answer = Some(true);
            }
            if secondary(ui, true, t("Keep online"))
                .on_hover_text(t("The placeholders come back at the next sync."))
                .clicked()
            {
                answer = Some(false);
            }
        });
    });
    if let Some(delete) = answer {
        app.engine.send(Command::ConfirmDeletes {
            account: account.id.clone(),
            paths: account.pending_deletes.clone(),
            delete,
        });
    }
}

/// The files that changed on this computer and online
/// (`Account::conflicts`): a problem that the user fixes. DriveCraft kept
/// all versions; the user chooses one in the conflict window.
fn conflicts_card(app: &mut App, ui: &mut Ui, account: &Account) {
    let tk = Tokens::of(ui);
    let n = account.conflicts.len();
    let mut open = false;
    Frame::new()
        .fill(tk.card)
        .stroke(Stroke::new(1.0, tk.warning))
        .corner_radius(CornerRadius::same(RADIUS_LG))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                widgets::icon_circle(ui, icons::TRIANGLE_ALERT, 40.0, tk.warning, tk.warning_soft);
                ui.add_space(6.0);
                bidi::column(ui, |ui| {
                    widgets::text_and_actions(
                        ui,
                        Align::Center,
                        |ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(tnf(
                                        n,
                                        "{n} conflict in {name}",
                                        "{n} conflicts in {name}",
                                        &[("name", &account.name)],
                                    ))
                                    .font(semibold(15.0))
                                    .color(tk.text),
                                )
                                .wrap(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(t(
                                        "These files changed on this computer and online. \
                                         DriveCraft kept all versions until you choose one.",
                                    ))
                                    .font(regular(12.5))
                                    .color(tk.text_dim),
                                )
                                .wrap(),
                            );
                        },
                        |ui, ()| {
                            if primary(ui, true, t("Resolve conflicts")).clicked() {
                                open = true;
                            }
                        },
                    );
                    ui.add_space(6.0);
                    for c in account.conflicts.iter().take(3) {
                        let (folder, name) = match c.path.rsplit_once('/') {
                            Some((folder, name)) => (Some(folder), name),
                            None => (None, c.path.as_str()),
                        };
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(icons::COPY)
                                    .font(icon_font(14.0))
                                    .color(tk.warning),
                            );
                            ui.label(RichText::new(name).font(medium(13.0)).color(tk.text));
                            if let Some(folder) = folder {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(folder)
                                            .font(regular(12.5))
                                            .color(tk.text_faint),
                                    )
                                    .truncate(),
                                );
                            }
                        });
                    }
                    if n > 3 {
                        ui.label(
                            RichText::new(tn(n - 3, "and {n} more", "and {n} more"))
                                .font(regular(12.5))
                                .color(tk.text_dim),
                        );
                    }
                });
            });
        });
    if open {
        app.conflicts_open = Some(account.id.clone());
    }
}

/// The answer to one conflict in the conflict window.
enum ConflictAnswer {
    Open(PathBuf),
    Keep { path: String, keep: Option<String> },
}

/// The conflict window: each file that changed on this computer and
/// online, with its versions. The user keeps one version, or all of them.
fn conflicts_dialog(app: &mut App, ui: &mut Ui, account: &Account) {
    let tk = Tokens::of(ui);
    let provider = provider_label(&account.provider);
    let busy = app
        .syncing
        .as_ref()
        .is_some_and(|s| s.account == account.id);
    let mut answer = None;
    let mut close = false;
    let frame = Frame::new()
        .fill(tk.card)
        .stroke(Stroke::new(1.0, tk.card_border))
        .corner_radius(CornerRadius::same(RADIUS_LG))
        .inner_margin(Margin::same(24));
    let modal = egui::Modal::new(Id::unique("conflicts"))
        .frame(frame)
        .show(ui.ctx(), |ui| {
            bidi::page(ui, |ui| {
                ui.set_width(620.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.label(
                    RichText::new(t("Choose the version to keep"))
                        .font(semibold(18.0))
                        .color(tk.text),
                );
                ui.label(
                    RichText::new(tf(
                        "These files changed on this computer and in {provider} between two \
                     syncs. DriveCraft moves the other versions to the Trash, and the next \
                     sync deletes them online.",
                        &[("provider", provider)],
                    ))
                    .font(regular(13.0))
                    .color(tk.text_dim),
                );
                ui.add_space(4.0);
                let max = (ui.ctx().content_rect().height() - 260.0).max(160.0);
                ScrollArea::vertical()
                    .max_height(max)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (i, c) in account.conflicts.iter().enumerate() {
                            if i > 0 {
                                widgets::separator(ui);
                            }
                            conflict_entry(ui, tk, account, c, provider, busy, &mut answer);
                        }
                    });
                if busy {
                    ui.label(
                        RichText::new(t(
                            "This account syncs now. Wait until the sync is complete.",
                        ))
                        .font(regular(12.5))
                        .color(tk.text_dim),
                    );
                }
                ui.add_space(6.0);
                ui.with_layout(bidi::end_layout(ui, Align::Center), |ui| {
                    if secondary(ui, true, t("Close")).clicked() {
                        close = true;
                    }
                });
            })
        });
    match answer {
        Some(ConflictAnswer::Open(path)) => crate::open_in_file_manager(&path),
        Some(ConflictAnswer::Keep { path, keep }) => {
            app.engine.send(Command::ResolveConflict {
                account: account.id.clone(),
                path,
                keep,
            });
            // The window closes with the last conflict.
            if account.conflicts.len() == 1 {
                app.conflicts_open = None;
            }
        }
        None => {}
    }
    if close || modal.should_close() {
        app.conflicts_open = None;
    }
}

/// One file in the conflict window: its name, its folder, and a row for
/// each version that is on this computer.
fn conflict_entry(
    ui: &mut Ui,
    tk: &Tokens,
    account: &Account,
    c: &drivecraft_core::conflicts::Conflict,
    provider: &str,
    busy: bool,
    answer: &mut Option<ConflictAnswer>,
) {
    use drivecraft_core::conflicts::Side;
    let (folder, name) = match c.path.rsplit_once('/') {
        Some((folder, name)) => (Some(folder), name),
        None => (None, c.path.as_str()),
    };
    ui.add_space(4.0);
    widgets::text_and_actions(
        ui,
        Align::Center,
        |ui| {
            ui.add(
                egui::Label::new(RichText::new(name).font(semibold(14.0)).color(tk.text))
                    .truncate(),
            );
            if let Some(folder) = folder {
                ui.add(
                    egui::Label::new(
                        RichText::new(folder)
                            .font(regular(12.0))
                            .color(tk.text_faint),
                    )
                    .truncate(),
                );
            }
        },
        |ui, ()| {
            if secondary(ui, !busy, t("Keep all"))
                .on_hover_text(t("All versions stay, each with its own name."))
                .clicked()
            {
                *answer = Some(ConflictAnswer::Keep {
                    path: c.path.clone(),
                    keep: None,
                });
            }
        },
    );
    for v in c.versions(&account.local_dir) {
        let file = v.path.rsplit('/').next().unwrap_or(&v.path).to_string();
        let from = match v.from {
            Some(Side::Here) => t("From this computer").to_string(),
            Some(Side::Online) => tf("From {provider}", &[("provider", provider)]),
            None => t("Version").to_string(),
        };
        let mut details = vec![i18n::bytes(v.size)];
        if let Some(time) = v.modified.and_then(local_time) {
            details.insert(0, tf("Changed {time}", &[("time", &time)]));
        }
        Frame::new()
            .fill(tk.field)
            .corner_radius(CornerRadius::same(RADIUS))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                widgets::text_and_actions(
                    ui,
                    Align::Center,
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.add(
                            egui::Label::new(
                                RichText::new(&from).font(medium(13.0)).color(tk.text),
                            )
                            .truncate(),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(bidi::line(
                                    ui,
                                    format!("{file} · {}", details.join(" · ")),
                                ))
                                .font(regular(12.0))
                                .color(tk.text_dim),
                            )
                            .truncate(),
                        );
                    },
                    |ui, ()| {
                        if primary(ui, !busy, t("Keep this version")).clicked() {
                            *answer = Some(ConflictAnswer::Keep {
                                path: c.path.clone(),
                                keep: Some(v.path.clone()),
                            });
                        }
                        if secondary(ui, true, t("Open")).clicked() {
                            *answer = Some(ConflictAnswer::Open(account.local_dir.join(&v.path)));
                        }
                    },
                );
            });
    }
    ui.add_space(4.0);
}

/// A modification time in the time zone of this computer, for example
/// "2026-12-15 14:02".
fn local_time(time: std::time::SystemTime) -> Option<String> {
    let ts = jiff::Timestamp::try_from(time).ok()?;
    Some(
        ts.to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%d %H:%M")
            .to_string(),
    )
}

/// A path for the UI, with "~" for the home folder.
fn short_path(path: &Path) -> String {
    match dirs_home().and_then(|h| {
        path.strip_prefix(h)
            .ok()
            .map(|p| PathBuf::from("~").join(p))
    }) {
        Some(p) => p.display().to_string(),
        None => path.display().to_string(),
    }
}

fn path_label(ui: &mut Ui, path: &Path) {
    let tk = Tokens::of(ui);
    Frame::new()
        .fill(tk.field)
        .corner_radius(CornerRadius::same(RADIUS - 2))
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(short_path(path))
                        .font(egui::FontId::monospace(11.5))
                        .color(tk.text_dim),
                )
                .truncate(),
            );
        });
}

// ---------------------------------------------------------------- activity

/// The account names by id, for the activity rows.
fn account_names(app: &App) -> HashMap<String, String> {
    app.accounts()
        .iter()
        .map(|a| (a.id.clone(), a.name.clone()))
        .collect()
}

/// The second line of a file: what happened, the account, and the folder.
/// An empty folder is the root of the account.
fn place(action: &str, account: Option<&str>, folder: &str) -> String {
    match (account, folder.is_empty()) {
        (Some(a), true) => tf(
            "{action} · {account} · in the root",
            &[("action", action), ("account", a)],
        ),
        (Some(a), false) => tf(
            "{action} · {account} · in {folder}",
            &[("action", action), ("account", a), ("folder", folder)],
        ),
        (None, true) => tf("{action} · in the root", &[("action", action)]),
        (None, false) => tf(
            "{action} · in {folder}",
            &[("action", action), ("folder", folder)],
        ),
    }
}

fn activity_row(ui: &mut Ui, entry: &Entry, names: &HashMap<String, String>) {
    let tk = Tokens::of(ui);
    let (icon, color, action) = match entry.kind {
        EntryKind::Success => (icons::CIRCLE_CHECK, tk.success, ""),
        EntryKind::Info => (icons::INFO, tk.text_faint, ""),
        EntryKind::Error => (icons::TRIANGLE_ALERT, tk.danger, ""),
        EntryKind::File(ChangeKind::Downloaded) => (icons::DOWNLOAD, tk.accent, t("Downloaded")),
        EntryKind::File(ChangeKind::Uploaded) => (icons::UPLOAD, tk.accent, t("Uploaded")),
        EntryKind::File(ChangeKind::DeletedHere) => (
            icons::TRASH,
            tk.text_dim,
            t("Deleted on this computer (deleted online)"),
        ),
        EntryKind::File(ChangeKind::Conflict) => (
            icons::COPY,
            tk.warning,
            t("Conflict copy (changed on both sides)"),
        ),
        EntryKind::File(ChangeKind::DeletedOnline) => (
            icons::TRASH,
            tk.text_dim,
            t("Deleted online (deleted on this computer)"),
        ),
    };
    let account = entry
        .account
        .as_ref()
        .map(|id| names.get(id).cloned().unwrap_or_else(|| id.clone()));
    // A file has a second line; a message has one when it is about an account.
    let two_lines = entry.folder.is_some() || account.is_some();
    ui.horizontal(|ui| {
        ui.set_min_height(if two_lines { 40.0 } else { 28.0 });
        ui.label(RichText::new(icon).font(icon_font(15.0)).color(color));
        ui.with_layout(bidi::end_layout(ui, Align::Center), |ui| {
            ui.label(
                RichText::new(&entry.time)
                    .font(regular(12.0))
                    .color(tk.text_faint),
            );
            ui.with_layout(bidi::start_layout(ui, Align::Center), |ui| {
                let second = match (&entry.folder, &account) {
                    (Some(folder), account) => Some(place(action, account.as_deref(), folder)),
                    (None, Some(a)) => Some(a.clone()),
                    (None, None) => None,
                };
                let font = if entry.folder.is_some() {
                    medium(13.0)
                } else {
                    regular(13.0)
                };
                let Some(second) = second else {
                    // A message: one line, centered on the icon.
                    ui.add(
                        egui::Label::new(RichText::new(&entry.text).font(font).color(tk.text))
                            .truncate(),
                    );
                    return;
                };
                bidi::column(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.add(
                        egui::Label::new(RichText::new(&entry.text).font(font).color(tk.text))
                            .truncate(),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(second)
                                .font(regular(11.5))
                                .color(tk.text_faint),
                        )
                        .truncate(),
                    );
                });
            });
        });
    });
}

fn activity(app: &mut App, ui: &mut Ui) {
    let tk = Tokens::of(ui);
    page_header(
        ui,
        t("Activity"),
        t("What DriveCraft did recently."),
        |ui| {
            if widgets::icon_button(ui, icons::EXTERNAL_LINK, t("Open the rclone log")).clicked() {
                open_in_file_manager(&drivecraft_core::Settings::log_file());
            }
        },
    );
    let names = account_names(app);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        if let Some(s) = &app.syncing {
            let name = names.get(&s.account).cloned().unwrap_or_default();
            syncing_now_card(ui, &name, s);
            ui.add_space(14.0);
        }
        card(ui, |ui| {
            if app.activity.is_empty() {
                ui.label(
                    RichText::new(t("Nothing yet."))
                        .font(regular(13.0))
                        .color(tk.text_faint),
                );
            }
            let n = app.activity.len();
            for (i, entry) in app.activity.iter().enumerate() {
                activity_row(ui, entry, &names);
                if i + 1 < n {
                    widgets::separator(ui);
                }
            }
        });
    });
}

/// The sync that runs now: its progress, and the files that transfer now.
/// Finished files go to the list below at once.
fn syncing_now_card(ui: &mut Ui, account: &str, s: &Syncing) {
    let tk = Tokens::of(ui);
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(15.0).color(tk.accent));
            ui.label(
                RichText::new(tf("Syncing {name} now", &[("name", account)]))
                    .font(semibold(14.0))
                    .color(tk.text),
            );
        });
        ui.add_space(2.0);
        ui.label(
            RichText::new(&s.text)
                .font(regular(12.5))
                .color(tk.text_dim),
        );
        ui.add_space(8.0);
        widgets::progress(ui, s.fraction);
        if !s.current.is_empty() {
            ui.add_space(6.0);
        }
        for tr in s.current.iter().take(8) {
            transfer_row(ui, tr);
        }
    });
}

fn transfer_row(ui: &mut Ui, tr: &Transfer) {
    let tk = Tokens::of(ui);
    let (icon, action) = match tr.kind {
        ChangeKind::Uploaded => (icons::UPLOAD, t("Uploading")),
        _ => (icons::DOWNLOAD, t("Downloading")),
    };
    let (folder, name) = tr.path.rsplit_once('/').unwrap_or(("", &tr.path));
    widgets::text_and_actions(
        ui,
        Align::Center,
        |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(40.0);
                ui.label(RichText::new(icon).font(icon_font(15.0)).color(tk.accent));
                bidi::column(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.add(
                        egui::Label::new(RichText::new(name).font(medium(13.0)).color(tk.text))
                            .truncate(),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(place(action, None, folder))
                                .font(regular(11.5))
                                .color(tk.text_faint),
                        )
                        .truncate(),
                    );
                });
            });
        },
        |ui, ()| {
            if let Some(f) = tr.fraction {
                ui.label(
                    RichText::new(format!("{:.0}%", f * 100.0))
                        .font(regular(12.0))
                        .color(tk.text_faint),
                );
            }
        },
    );
}

// ---------------------------------------------------------------- settings

/// The settings of the app. The settings of an account are on its page.
/// The parent folder of the folders of new accounts (issue #41), with
/// "Change…", and "Use default" when the user selected a folder.
fn accounts_folder_row(app: &mut App, ui: &mut Ui, s: &drivecraft_core::Settings) {
    let Some(home) = dirs_home() else {
        return;
    };
    let root = s.accounts_root(&home);
    widgets::text_and_actions(
        ui,
        Align::Center,
        |ui| {
            widgets::setting_label(
                ui,
                t("Folder for new accounts"),
                t("Each new account gets a folder in it. \
                   The folders of the current accounts stay where they are."),
            );
            path_label(ui, &root);
        },
        |ui, ()| {
            if secondary(ui, true, t("Change…")).clicked() {
                // The answer comes in a later frame (App::handle_dialogs).
                if app.dialogs.is_open() || app.dialogs.queued() > 0 {
                    app.dialogs.raise();
                } else {
                    // `~/DriveCraft` can be missing before the first sync.
                    let start = if root.is_dir() { &root } else { &home };
                    app.dialogs.ask(
                        craft_dialogs::FileDialog::folder().directory(start),
                        FolderFor::NewAccounts,
                    );
                }
            }
            if s.accounts_folder.is_some() && secondary(ui, true, t("Use default")).clicked() {
                app.engine.send(Command::SetAccountsFolder(None));
            }
        },
    );
}

fn settings(app: &mut App, ui: &mut Ui) {
    page_header(
        ui,
        t("Settings"),
        t("Sync, appearance, and language, for all accounts."),
        |_| {},
    );
    let Some(s) = app.settings.clone() else {
        return;
    };
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        card(ui, |ui| {
            card_title(ui, icons::REFRESH, tc("heading", "Sync"), None);
            ui.add_space(6.0);
            let mut edit = Edit::None;
            setting_row(
                ui,
                t("Sync every"),
                t("How often DriveCraft checks each account for changes."),
                |ui, label| {
                    let value = egui::DragValue::new(&mut app.form_interval).range(1..=1440);
                    let field = ui.add(with_unit(ui, value, t("min"))).labelled_by(label);
                    edit.add(ui, &field);
                },
            );
            widgets::separator(ui);
            let [upload, download] = &mut app.form_limits;
            speed_limit_row(
                ui,
                t("Upload limit"),
                t("The highest upload speed in MB/s, for all accounts together."),
                upload,
                &mut edit,
            );
            widgets::separator(ui);
            speed_limit_row(
                ui,
                t("Download limit"),
                t("The highest download speed in MB/s, for all accounts together."),
                download,
                &mut edit,
            );
            match edit {
                Edit::None => {}
                Edit::Active(field) => app.editing_number = Some(field),
                Edit::Cancelled => app.reset_numbers(),
            }
            widgets::separator(ui);
            accounts_folder_row(app, ui, &s);
            widgets::separator(ui);
            let blocked: usize = s.accounts.iter().map(|a| a.blocked_files.len()).sum();
            let mut description = String::from(t(
                "Cloud providers can block files that they mark as infected with a virus. \
                 Turn this on to download them anyway. Scan such files before you open them.",
            ));
            if blocked > 0 {
                description.push(' ');
                description.push_str(&tn(
                    blocked,
                    "{n} file is blocked now.",
                    "{n} files are blocked now.",
                ));
            }
            setting_row(ui, t("Download blocked files"), &description, |ui, _| {
                let (rect, _) = ui.allocate_exact_size(vec2(34.0, 20.0), Sense::hover());
                let on = s.download_blocked_files;
                if widgets::toggle_at(
                    ui,
                    rect,
                    Id::unique("download-blocked-files"),
                    on,
                    true,
                    t("Download blocked files"),
                )
                .clicked()
                {
                    app.change_prefs(|p| p.download_blocked_files = !on);
                }
            });
            // The screenshot tests show the switch too.
            if crate::autostart::supported() || cfg!(test) {
                widgets::separator(ui);
                setting_row(
                    ui,
                    t("Start at login"),
                    t("DriveCraft starts when you sign in to this computer, so your files stay in sync."),
                    |ui, _| {
                        let (rect, _) = ui.allocate_exact_size(vec2(34.0, 20.0), Sense::hover());
                        let on = s.start_at_login;
                        if widgets::toggle_at(
                            ui,
                            rect,
                            Id::unique("start-at-login"),
                            on,
                            true,
                            t("Start at login"),
                        )
                        .clicked()
                        {
                            app.change_prefs(|p| p.start_at_login = !on);
                        }
                    },
                );
            }
            widgets::separator(ui);
            setting_row(
                ui,
                t("Check for updates"),
                t("Once a day, DriveCraft asks GitHub for a new version. It sends no data about \
                   you. Homebrew, Scoop, Flatpak, and the AUR update DriveCraft themselves."),
                |ui, _| {
                    let (rect, _) = ui.allocate_exact_size(vec2(34.0, 20.0), Sense::hover());
                    let on = s.check_updates;
                    if widgets::toggle_at(
                        ui,
                        rect,
                        Id::unique("check-updates"),
                        on,
                        true,
                        t("Check for updates"),
                    )
                    .clicked()
                    {
                        app.change_prefs(|p| p.check_updates = !on);
                    }
                },
            );
        });
        ui.add_space(14.0);

        card(ui, |ui| {
            card_title(ui, icons::SUN_MOON, t("Appearance"), None);
            ui.add_space(6.0);
            setting_row(
                ui,
                t("Theme"),
                t("Follow the system, or select light or dark."),
                |ui, _| {
                    let items = [
                        (icons::SUN_MOON, t("System")),
                        (icons::SUN, t("Light")),
                        (icons::MOON, t("Dark")),
                    ];
                    let selected = match app.appearance {
                        Appearance::System => 0,
                        Appearance::Light => 1,
                        Appearance::Dark => 2,
                    };
                    if let Some(i) = widgets::segmented(ui, &items, selected) {
                        let a = [Appearance::System, Appearance::Light, Appearance::Dark][i];
                        app.set_appearance(ui.ctx(), a);
                    }
                },
            );
        });
        ui.add_space(14.0);

        card(ui, |ui| {
            card_title(ui, icons::LANGUAGES, t("Language"), None);
            ui.add_space(6.0);
            setting_row(
                ui,
                t("Language of DriveCraft"),
                t("The default is the language of the system. Messages that DriveCraft \
                   showed before do not change."),
                language_menu,
            );
        });
        ui.add_space(10.0);
        if secondary(ui, true, t("About DriveCraft")).clicked() {
            app.about = Some(AboutTab::About);
        }
    });
}

/// The list of languages: the language of the system, then each language
/// by its own name. The selection applies at once.
fn language_menu(ui: &mut Ui, label: Id) {
    let selected = i18n::selected();
    let system = tf(
        "System ({language})",
        &[("language", &i18n::name(i18n::system_language()))],
    );
    let languages = i18n::languages();
    let shown = languages
        .iter()
        .find(|(code, _)| *code == selected)
        .map_or(system.clone(), |(_, name)| name.clone());
    let mut choice = None;
    egui::ComboBox::from_id_salt("language")
        .selected_text(shown)
        .width(190.0)
        .show_ui(ui, |ui| {
            if ui.selectable_label(selected.is_empty(), &system).clicked() {
                choice = Some(String::new());
            }
            for (code, name) in &languages {
                if ui.selectable_label(*code == selected, name).clicked() {
                    choice = Some(code.clone());
                }
            }
        })
        .response
        .labelled_by(label);
    if let Some(code) = choice {
        i18n::set_language(&code);
        ui.ctx().request_repaint();
    }
}

/// A settings row: the title and description on the left, controls on the right.
/// `controls` gets the id of the title label, to name its control for screen readers.
/// A number field with its unit after the number.
fn with_unit<'a>(ui: &Ui, value: egui::DragValue<'a>, unit: &str) -> egui::DragValue<'a> {
    // DragValue puts its parts from left to right, so in a right-to-left
    // language the unit goes before the number (on its left).
    if bidi::rtl(ui) {
        // A gap in place of the space: a right-to-left part drops a space at
        // its edge.
        let gap = egui::Atom::paint(vec2(4.0, 0.0), |_, _| {});
        value.prefix((unit.to_string(), gap))
    } else {
        value.suffix(format!(" {unit}"))
    }
}

/// What the user does with the number fields of Settings in this frame. A
/// number changes at each key and at each step of a drag, so DriveCraft saves
/// it only after the edit (`App::save_numbers`).
enum Edit {
    None,
    Active(Id),
    /// Escape: the saved values come back.
    Cancelled,
}

impl Edit {
    fn add(&mut self, ui: &Ui, field: &egui::Response) {
        // In a different window, the user left the field too.
        let window = ui.input(|i| i.focused);
        if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            *self = Edit::Cancelled;
        } else if field.dragged() || (field.has_focus() && window) {
            *self = Edit::Active(field.id);
        }
    }
}

/// The speed limit when the user sets it to on (10 MB/s).
const FIRST_SPEED_LIMIT_KIB: u64 = 10 * 1024;

/// A speed limit from MB/s, in steps of 0.1 MB/s. A small number, also 0, is
/// the lowest limit: only the switch removes the limit.
fn limit_kib(mb: f64) -> u64 {
    let mb = (mb * 10.0).round().max(1.0) / 10.0;
    ((mb * 1024.0).round() as u64).min(MAX_SPEED_LIMIT_KIB)
}

/// A switch for the limit, and the number field only while the limit is on.
fn speed_limit_row(ui: &mut Ui, title: &str, description: &str, kib: &mut u64, edit: &mut Edit) {
    setting_row(ui, title, description, |ui, label| {
        let (rect, _) = ui.allocate_exact_size(vec2(34.0, 20.0), Sense::hover());
        let on = *kib > 0;
        if widgets::toggle_at(
            ui,
            rect,
            Id::unique(("speed-limit", title)),
            on,
            true,
            title,
        )
        .clicked()
        {
            *kib = if on { 0 } else { FIRST_SPEED_LIMIT_KIB };
        }
        if *kib == 0 {
            return;
        }
        ui.add_space(8.0);
        let value = egui::DragValue::from_get_set(|new| {
            if let Some(mb) = new {
                *kib = limit_kib(mb);
            }
            *kib as f64 / 1024.0
        })
        .range(0.0..=MAX_SPEED_LIMIT_KIB as f64 / 1024.0)
        .speed(0.1)
        .custom_formatter(|mb, _| i18n::decimal(mb))
        .custom_parser(i18n::parse_decimal);
        let field = ui.add(with_unit(ui, value, t("MB/s"))).labelled_by(label);
        edit.add(ui, &field);
    });
}

fn setting_row(ui: &mut Ui, title: &str, description: &str, controls: impl FnOnce(&mut Ui, Id)) {
    widgets::text_and_actions(
        ui,
        Align::Center,
        |ui| {
            ui.set_min_height(44.0);
            widgets::setting_label(ui, title, description)
        },
        controls,
    );
}

// ---------------------------------------------------------------- account page

fn account_page(app: &mut App, ui: &mut Ui, account: &Account) {
    let subtitle = format!(
        "{} · {}",
        provider_label(&account.provider),
        short_path(&account.local_dir)
    );
    let tab = app.account_tab;
    page_header(ui, &account.name, &subtitle, |ui| {
        if tab == AccountTab::Folders
            && widgets::icon_button(ui, icons::LIST_RESTART, t("Reload the folder list")).clicked()
        {
            app.trees.remove(&account.id);
        }
    });
    let items = [
        (icons::FOLDER, t("Folders")),
        (icons::CIRCLE_USER, t("Account")),
    ];
    let selected = match tab {
        AccountTab::Folders => 0,
        AccountTab::Account => 1,
    };
    if let Some(i) = widgets::segmented(ui, &items, selected) {
        app.account_tab = [AccountTab::Folders, AccountTab::Account][i];
        app.sign_out = None;
    }
    ui.add_space(14.0);
    sign_in_again_card(app, ui, account);
    match app.account_tab {
        AccountTab::Folders => folders(app, ui, account),
        AccountTab::Account => account_settings(app, ui, account),
    }
}

enum FolderAction {
    Expand(String),
    Collapse(String),
    Load(String),
    Keep(String, bool),
    OnDemand(String),
    FreeUp(String),
    /// The files in the root of the account: on demand, or synced.
    Root(bool),
}

fn folders(app: &mut App, ui: &mut Ui, account: &Account) {
    let tk = Tokens::of(ui);
    if account.awaiting_selection {
        first_sync_card(app, ui, account);
        ui.add_space(14.0);
    }
    let mut actions = Vec::new();
    let syncing = app
        .syncing
        .as_ref()
        .is_some_and(|s| s.account == account.id);
    let tree = app.trees.entry(account.id.clone()).or_default();
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        list_card(ui, |ui| {
            // The files in the root of the account, then the folders.
            let root = t("Files in the root");
            folder_row(
                ui,
                tk,
                0,
                "",
                root,
                &tree.nodes,
                account,
                false,
                syncing,
                &mut actions,
            );
            folder_children(ui, tk, 0, "", tree, account, syncing, &mut actions);
        });
    });
    for a in actions {
        let tree = app.trees.entry(account.id.clone()).or_default();
        match a {
            FolderAction::Expand(p) => {
                tree.expanded.insert(p);
            }
            FolderAction::Collapse(p) => {
                tree.expanded.remove(&p);
            }
            FolderAction::Load(p) => {
                tree.nodes.insert(p.clone(), DirNode::Loading);
                app.engine.send(Command::ListDir {
                    account: account.id.clone(),
                    path: p,
                });
            }
            FolderAction::Keep(path, keep) => app.engine.send(Command::SetKeep {
                account: account.id.clone(),
                path,
                keep,
            }),
            FolderAction::OnDemand(path) => app.engine.send(Command::SetOnlineOnly {
                account: account.id.clone(),
                path,
            }),
            FolderAction::FreeUp(path) => app.engine.send(Command::FreeUp {
                account: account.id.clone(),
                path,
            }),
            FolderAction::Root(on) => app.engine.send(Command::SetRootOnDemand {
                account: account.id.clone(),
                on,
            }),
        }
    }
}

/// After a sign-in: the user switches off the folders that stay only
/// online, then starts the first sync. Nothing downloads before that.
fn first_sync_card(app: &mut App, ui: &mut Ui, account: &Account) {
    card(ui, |ui| {
        widgets::text_and_actions(
            ui,
            Align::Center,
            |ui| {
                card_title(
                    ui,
                    icons::FOLDER_CHECK,
                    t("Choose the folders for this computer"),
                    Some(t("Turn off the folders that you want only online. \
                         Nothing downloads until you start the first sync.")),
                );
            },
            |ui, ()| {
                if primary(
                    ui,
                    true,
                    &format!("{}  {}", icons::REFRESH, t("Start sync")),
                )
                .clicked()
                {
                    app.engine
                        .send(Command::ConfirmSelection(account.id.clone()));
                    app.page = Page::Overview;
                }
            },
        );
    });
}

/// The Account tab: storage, the local folder, sync, and sign out.
fn account_settings(app: &mut App, ui: &mut Ui, account: &Account) {
    let id = account.id.clone();
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        card(ui, |ui| {
            card_title(ui, icons::CIRCLE_USER, t("Account"), None);
            ui.add_space(6.0);
            setting_row(
                ui,
                t("Name"),
                t("The name in DriveCraft. It does not change the folder."),
                |ui, label| {
                    let editing = app.form_name.as_ref().is_some_and(|(i, _)| *i == id);
                    if !editing {
                        app.form_name = Some((id.clone(), account.name.clone()));
                    }
                    let Some((_, text)) = app.form_name.as_mut() else {
                        return;
                    };
                    let changed = text.trim() != account.name && !text.trim().is_empty();
                    if primary(ui, changed, t("Rename")).clicked() {
                        app.engine.send(Command::UpdateAccount {
                            account: id.clone(),
                            name: text.clone(),
                            local_dir: account.local_dir.clone(),
                        });
                    }
                    ui.add_sized(
                        vec2(180.0, 32.0),
                        egui::TextEdit::singleline(text).align(Align2::LEFT_CENTER),
                    )
                    .labelled_by(label);
                },
            );
            widgets::separator(ui);
            let used = match app.storage.get(&id) {
                Some((used, total)) => tf(
                    "{used} of {total} used on {provider}.",
                    &[
                        ("used", &i18n::bytes(*used)),
                        ("total", &i18n::bytes(*total)),
                        ("provider", provider_label(&account.provider)),
                    ],
                ),
                None if app.no_storage.contains(&id) => tf(
                    "{provider} does not report the storage use.",
                    &[("provider", provider_label(&account.provider))],
                ),
                None => t("Reading the storage use…").into(),
            };
            ui.add_space(6.0);
            widgets::setting_label(ui, t("Storage"), &used);
            ui.add_space(6.0);
            let fraction = app
                .storage
                .get(&id)
                .map(|(u, t)| if *t > 0 { *u as f32 / *t as f32 } else { 0.0 });
            if let Some(f) = fraction {
                widgets::progress(ui, Some(f));
                ui.add_space(6.0);
            }
        });
        ui.add_space(14.0);

        card(ui, |ui| {
            card_title(ui, icons::FOLDER, t("Folder on this computer"), None);
            ui.add_space(6.0);
            widgets::text_and_actions(
                ui,
                Align::Center,
                |ui| {
                    widgets::setting_label(
                        ui,
                        t("Location"),
                        t("If you change it, the next sync fills the new folder. \
                           The old folder stays as it is."),
                    );
                    path_label(ui, &account.local_dir);
                },
                |ui, ()| {
                    let busy = app.syncing.as_ref().is_some_and(|s| s.account == id);
                    if secondary(ui, !busy, t("Change…")).clicked() {
                        // The answer comes in a later frame (App::handle_dialogs).
                        if app.dialogs.is_open() || app.dialogs.queued() > 0 {
                            app.dialogs.raise();
                        } else {
                            app.dialogs.ask(
                                craft_dialogs::FileDialog::folder().directory(&account.local_dir),
                                FolderFor::Account(id.clone()),
                            );
                        }
                    }
                    if secondary(ui, true, &format!("{}  {}", icons::FOLDER_OPEN, t("Open")))
                        .on_hover_text(tf("Open in {app}", &[("app", file_manager_name())]))
                        .clicked()
                    {
                        let _ = std::fs::create_dir_all(&account.local_dir);
                        open_in_file_manager(&account.local_dir);
                    }
                },
            );
            for name in &account.local_only {
                widgets::separator(ui);
                setting_row(
                    ui,
                    name,
                    t("Only on this computer. This folder does not sync."),
                    |ui, _| {
                        if secondary(ui, true, &format!("{}  {}", icons::UPLOAD, t("Sync")))
                            .on_hover_text(t("Upload this folder and keep it in sync"))
                            .clicked()
                        {
                            app.engine.send(Command::SetKeep {
                                account: id.clone(),
                                path: name.clone(),
                                keep: true,
                            });
                        }
                    },
                );
            }
        });
        ui.add_space(14.0);

        card(ui, |ui| {
            card_title(ui, icons::REFRESH, tc("heading", "Sync"), None);
            ui.add_space(6.0);
            let busy = app.syncing.as_ref().is_some_and(|s| s.account == id);
            let status = app.account_status(&id);
            setting_row(
                ui,
                t("Sync now"),
                &if app.sync_waiting.contains(&id) {
                    t("The sync starts after the sync that runs now.").to_string()
                } else {
                    t("Syncs only this account. The other accounts sync at the interval in Settings.")
                        .to_string()
                },
                |ui, _| {
                    if secondary(
                        ui,
                        can_sync_now(app, &status, &id),
                        &format!("{}  {}", icons::REFRESH, t("Sync now")),
                    )
                    .clicked()
                    {
                        app.sync_account(&id);
                    }
                },
            );
            widgets::separator(ui);
            setting_row(
                ui,
                t("Full resync"),
                t("Compares all synced files again. Use this after a sync problem."),
                |ui, _| {
                    if secondary(ui, !busy, t("Run full resync")).clicked() {
                        app.engine.send(Command::ForceResync(id.clone()));
                    }
                },
            );
            widgets::separator(ui);
            setting_row(
                ui,
                t("Sign in again"),
                &tf(
                    "Use this when DriveCraft cannot connect to {provider}, for example after \
                     you changed your password.",
                    &[("provider", provider_label(&account.provider))],
                ),
                |ui, _| {
                    let idle = app.sign_in.is_idle()
                        && app.password_form.is_none()
                        && app.keys_form.is_none();
                    if secondary(ui, idle, t("Sign in again")).clicked() {
                        start_sign_in_again(app, account);
                    }
                },
            );
            widgets::separator(ui);
            setting_row(
                ui,
                t("Sign out"),
                t("DriveCraft stops syncing this account. You select what happens to the folder."),
                |ui, _| {
                    if secondary(ui, true, &format!("{}  {}", icons::LOG_OUT, t("Sign out…")))
                        .clicked()
                    {
                        app.sign_out = Some(SignOut {
                            account: id.clone(),
                            trash: false,
                            hidden: account.hidden_folders_with_files(),
                        });
                    }
                },
            );
        });
    });
    sign_out_dialog(app, ui, account);
}

/// Asks what happens to the folder of an account that signs out.
fn sign_out_dialog(app: &mut App, ui: &mut Ui, account: &Account) {
    let Some(trash) = app
        .sign_out
        .as_ref()
        .filter(|s| s.account == account.id)
        .map(|s| s.trash)
    else {
        return;
    };
    let tk = Tokens::of(ui);
    let provider = provider_label(&account.provider);
    let busy = app
        .syncing
        .as_ref()
        .is_some_and(|s| s.account == account.id);
    // Folders that are not online: they go to the Trash with the rest. The
    // engine reads them again before the Trash move
    // (`Account::folders_only_here`).
    let local: Vec<String> = account
        .local_only
        .iter()
        .cloned()
        .chain(
            app.new_folders
                .get(&account.id)
                .cloned()
                .unwrap_or_default(),
        )
        .chain(
            app.sign_out
                .as_ref()
                .map(|s| s.hidden.clone())
                .unwrap_or_default(),
        )
        .collect();
    let mut choice = trash;
    let mut cancel = false;
    let mut confirm = false;
    let frame = Frame::new()
        .fill(tk.card)
        .stroke(Stroke::new(1.0, tk.card_border))
        .corner_radius(CornerRadius::same(RADIUS_LG))
        .inner_margin(Margin::same(24));
    let modal = egui::Modal::new(Id::unique("sign-out"))
        .frame(frame)
        .show(ui.ctx(), |ui| {
            bidi::page(ui, |ui| {
                ui.set_width(460.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.label(
                    RichText::new(tf("Sign out of {name}?", &[("name", &account.name)]))
                        .font(semibold(18.0))
                        .color(tk.text),
                );
                ui.label(
                    RichText::new(tf(
                        "DriveCraft stops syncing this account. Your files stay in {provider}.",
                        &[("provider", provider)],
                    ))
                    .font(regular(13.0))
                    .color(tk.text_dim),
                );
                ui.add_space(6.0);
                if widgets::choice(
                    ui,
                    !choice,
                    t("Keep the folder on this computer"),
                    &tf(
                        "{folder} and its files stay as they are. They do not sync any more.",
                        &[("folder", &short_path(&account.local_dir))],
                    ),
                )
                .clicked()
                {
                    choice = false;
                }
                if widgets::choice(
                    ui,
                    choice,
                    t("Move the folder to the Trash"),
                    t(
                        "DriveCraft syncs one last time, then moves the folder to the Trash. \
                   If the sync fails, the account and the folder stay.",
                    ),
                )
                .clicked()
                {
                    choice = true;
                }
                if choice && !local.is_empty() {
                    ui.add_space(2.0);
                    Frame::new()
                        .fill(tk.warning_soft)
                        .corner_radius(CornerRadius::same(RADIUS))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new(tf(
                                    "These folders are only on this computer. They go to the \
                                 Trash too: {folders}.",
                                    &[("folders", &local.join(", "))],
                                ))
                                .font(regular(12.5))
                                .color(tk.text),
                            );
                        });
                }
                if busy && !choice {
                    ui.label(
                        RichText::new(t(
                            "This account syncs now. Wait until the sync is complete.",
                        ))
                        .font(regular(12.5))
                        .color(tk.text_dim),
                    );
                }
                ui.add_space(10.0);
                ui.with_layout(bidi::end_layout(ui, Align::Center), |ui| {
                    let label = format!("{}  {}", icons::LOG_OUT, t("Sign out"));
                    if widgets::danger(ui, !(busy && !choice), &label).clicked() {
                        confirm = true;
                    }
                    if secondary(ui, true, t("Cancel")).clicked() {
                        cancel = true;
                    }
                });
            })
        });
    if confirm {
        app.engine.send(Command::RemoveAccount {
            account: account.id.clone(),
            trash_folder: choice,
            // The engine checks them again just before the Trash move.
            only_here: local.clone(),
        });
        app.sign_out = None;
    } else if cancel || modal.should_close() {
        app.sign_out = None;
    } else if let Some(s) = &mut app.sign_out {
        s.trash = choice;
    }
}

/// `syncing` is true while the account syncs.
#[allow(clippy::too_many_arguments)]
fn folder_children(
    ui: &mut Ui,
    tk: &Tokens,
    depth: usize,
    path: &str,
    tree: &Tree,
    s: &Account,
    syncing: bool,
    actions: &mut Vec<FolderAction>,
) {
    let expanded = &tree.expanded;
    let indent = 12.0 + depth as f32 * 24.0;
    match tree.nodes.get(path) {
        None | Some(DirNode::Loading) => {
            if !tree.nodes.contains_key(path) {
                actions.push(FolderAction::Load(path.to_string()));
            }
            ui.horizontal(|ui| {
                ui.set_min_height(38.0);
                ui.add_space(indent + 24.0);
                ui.add(egui::Spinner::new().size(14.0).color(tk.text_faint));
                ui.label(
                    RichText::new(t("Loading…"))
                        .font(regular(12.5))
                        .color(tk.text_faint),
                );
            });
        }
        Some(DirNode::Failed(e)) => {
            ui.horizontal(|ui| {
                ui.set_min_height(38.0);
                ui.add_space(indent + 24.0);
                ui.label(
                    RichText::new(icons::TRIANGLE_ALERT)
                        .font(icon_font(14.0))
                        .color(tk.danger),
                );
                ui.add(
                    egui::Label::new(RichText::new(e).font(regular(12.5)).color(tk.danger))
                        .truncate(),
                );
            });
        }
        Some(DirNode::Loaded(children)) if children.is_empty() => {
            if depth == 0 {
                ui.horizontal(|ui| {
                    ui.set_min_height(38.0);
                    ui.add_space(indent);
                    ui.label(
                        RichText::new(t("This account has no folders."))
                            .font(regular(13.0))
                            .color(tk.text_faint),
                    );
                });
            }
        }
        Some(DirNode::Loaded(children)) => {
            for name in children {
                let child = if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}/{name}")
                };
                folder_row(
                    ui,
                    tk,
                    depth,
                    &child,
                    name,
                    &tree.nodes,
                    s,
                    expanded.contains(&child),
                    syncing,
                    actions,
                );
                if expanded.contains(&child) {
                    folder_children(ui, tk, depth + 1, &child, tree, s, syncing, actions);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn folder_row(
    ui: &mut Ui,
    tk: &Tokens,
    depth: usize,
    path: &str,
    name: &str,
    tree: &HashMap<String, DirNode>,
    s: &Account,
    open: bool,
    syncing: bool,
    actions: &mut Vec<FolderAction>,
) {
    // The path "" is the row of the files in the root of the account. They
    // are on demand or synced: they have no "Off".
    let root = path.is_empty();
    let keep = match (root, s.root_on_demand) {
        (true, true) => KeepState::OnlineOnly { inherited: false },
        (true, false) => KeepState::Kept,
        (false, _) => s.keep_state(path),
    };
    let on_demand = matches!(keep, KeepState::OnlineOnly { .. });
    // The second line: a change that waits for the next sync, or "Free up
    // space" for a folder with files on demand.
    let status = match keep {
        KeepState::Pending { keep: true } => Some(t("Downloads at next sync")),
        KeepState::Pending { keep: false } => Some(t("Removed at next sync")),
        // The sync starts at once; it waits only for the sync of another
        // account.
        _ if on_demand && s.frees_up(path) => Some(if syncing {
            t("Freeing up space…")
        } else {
            t("Frees space at next sync")
        }),
        _ => None,
    };
    let free_up = on_demand && status.is_none() && has_real_files(ui, s, path);
    let two_lines = status.is_some() || free_up;
    let height = if two_lines { 52.0 } else { 40.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let id = Id::unique(("folder", path));
    let leaf = root || matches!(tree.get(path), Some(DirNode::Loaded(c)) if c.is_empty());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS), tk.hover);
    }
    let cy = rect.center().y;
    // Distances from the start edge (the right edge in a right-to-left language).
    let e = bidi::Edges::new(ui, rect);
    let x0 = 12.0 + depth as f32 * 24.0;
    let chevron = if open {
        icons::CHEVRON_DOWN
    } else {
        bidi::toward_end(ui)
    };
    let p = ui.painter();

    if !leaf {
        p.text(
            pos2(e.start(x0 + 8.0), cy),
            Align2::CENTER_CENTER,
            chevron,
            icon_font(14.0),
            tk.text_faint,
        );
    }
    let folder_icon = if keep.is_on() {
        icons::FOLDER_CHECK
    } else if on_demand {
        icons::CLOUD
    } else {
        icons::FOLDER
    };
    let folder_color = if keep.is_on() || on_demand {
        tk.accent
    } else {
        tk.icon
    };
    p.text(
        pos2(e.start(x0 + 34.0), cy),
        Align2::CENTER_CENTER,
        folder_icon,
        icon_font(17.0),
        folder_color,
    );

    // The state of the folder: Off, On demand, or On.
    let (off, demand, on) = (t("Off"), t("On demand"), t("On"));
    let inherited = match keep {
        KeepState::Inherited => Some(t("A parent folder syncs, so this folder syncs too")),
        KeepState::OnlineOnly { inherited: true } => Some(t(
            "A parent folder has files on demand, so this folder has them too",
        )),
        _ => None,
    };
    let demand_hover = if root || s.can_be_online_only(path) || on_demand {
        t("The files show as placeholders. A file downloads when you open its placeholder.")
    } else if matches!(keep, KeepState::Pending { .. }) {
        t("You can select this after the next sync.")
    } else {
        t("A folder in this folder syncs. Set that folder to Off first.")
    };
    let state_name = |state: &str| tf("{name}: {state}", &[("name", name), ("state", state)]);
    let off_part = widgets::Segment {
        label: off,
        name: state_name(off),
        enabled: true,
        hover: inherited.unwrap_or(t("The folder is not on this computer.")),
    };
    let demand_part = widgets::Segment {
        label: demand,
        name: state_name(demand),
        enabled: root || s.can_be_online_only(path),
        hover: inherited.unwrap_or(demand_hover),
    };
    let on_part = widgets::Segment {
        label: on,
        name: state_name(on),
        enabled: true,
        hover: inherited.unwrap_or(if root {
            t("The files in the root of the account sync to this computer.")
        } else {
            t("All files of the folder are on this computer.")
        }),
    };
    let (items, selected) = if root {
        (vec![demand_part, on_part], usize::from(!on_demand))
    } else {
        let selected = if on_demand {
            1
        } else if keep.is_on() {
            2
        } else {
            0
        };
        (vec![off_part, demand_part, on_part], selected)
    };
    let labels: Vec<&str> = items.iter().map(|i| i.label).collect();
    let control_w = widgets::segmented_width(ui, &labels);
    let clicked = widgets::segmented_at(
        ui,
        e.end(12.0),
        cy,
        id.with("state"),
        &items,
        selected,
        inherited.is_none(),
    );

    let name_start = e.start(x0 + 50.0);
    let name_rect = e.span(name_start, e.end(12.0 + control_w + 16.0));
    let name_y = if two_lines { cy - 9.0 } else { cy };
    ui.painter().with_clip_rect(name_rect).text(
        pos2(name_start, name_y),
        e.start_anchor(),
        name,
        medium(13.5),
        tk.text,
    );
    let mut link_clicked = false;
    if let Some(status) = &status {
        ui.painter().with_clip_rect(name_rect).text(
            pos2(name_start, cy + 10.0),
            e.start_anchor(),
            status,
            medium(11.5),
            tk.warning,
        );
    } else if free_up {
        let label = t("Keep only online");
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_string(), medium(11.5), tk.accent_text);
        let link_rect = Rect::from_min_size(
            pos2(
                e.left_of(name_start, galley.size().x),
                cy + 10.0 - galley.size().y / 2.0,
            ),
            galley.size(),
        )
        .intersect(name_rect);
        let link = ui.interact(link_rect, id.with("free"), Sense::click());
        link.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Link,
                true,
                tf("Keep the files of {name} only online", &[("name", name)]),
            )
        });
        let color = if link.hovered() {
            tk.accent
        } else {
            tk.accent_text
        };
        ui.painter()
            .with_clip_rect(name_rect)
            .galley(link_rect.min, galley, color);
        link_clicked = link
            .on_hover_text(t(
                "After the next sync, the files that are the same as online become placeholders again.",
            ))
            .on_hover_cursor(CursorIcon::PointingHand)
            .clicked();
    }

    if let Some(i) = clicked {
        actions.push(match (root, i) {
            (true, 0) => FolderAction::Root(true),
            (true, _) => FolderAction::Root(false),
            (false, 0) => FolderAction::Keep(path.to_string(), false),
            (false, 1) => FolderAction::OnDemand(path.to_string()),
            (false, _) => FolderAction::Keep(path.to_string(), true),
        });
    } else if link_clicked {
        actions.push(FolderAction::FreeUp(path.to_string()));
    } else if resp.clicked() && !leaf {
        actions.push(if open {
            FolderAction::Collapse(path.into())
        } else {
            FolderAction::Expand(path.into())
        });
    }
    if !leaf {
        resp.on_hover_cursor(CursorIcon::PointingHand);
    }
}

/// True when the folder `path` (or the root, for "") holds files that
/// "Free up space" can free. The answer stays for 5 seconds, because the
/// check reads the local folder.
fn has_real_files(ui: &Ui, s: &Account, path: &str) -> bool {
    let id = Id::unique(("real-files", &s.id, path));
    let now = ui.ctx().input(|i| i.time);
    if let Some((time, found)) = ui.data(|d| d.get_temp::<(f64, bool)>(id))
        && now - time < 5.0
    {
        return found;
    }
    let found = drivecraft_core::ondemand::has_real_files(&s.local_dir, path);
    ui.data_mut(|d| d.insert_temp(id, (now, found)));
    found
}

pub fn welcome(app: &mut App, ui: &mut Ui) {
    let tk = Tokens::of(ui);
    egui::CentralPanel::default()
        .frame(Frame::new().fill(tk.chrome))
        .show(ui, |ui| {
            centered(ui, 480.0, |ui| {
                let icon = app.app_icon(ui.ctx());
                ui.add(egui::Image::new(&icon).fit_to_exact_size(vec2(88.0, 88.0)));
                ui.add_space(18.0);
                ui.label(widgets::wordmark(
                    t("Welcome to DriveCraft"),
                    semibold(26.0),
                    tk.text,
                    tk.craft,
                ));
                ui.add_space(4.0);
                ui.label(
                    RichText::new(t(
                        "An open source client for OneDrive, Dropbox, Box, and more.\n\
                         Sign in to your first account to start.",
                    ))
                    .font(regular(14.0))
                    .color(tk.text_dim),
                );
                ui.add_space(22.0);
                ui.with_layout(bidi::column_layout(ui), |ui| sign_in(app, ui));
                ui.add_space(28.0);
                official_app_steps(ui);
                ui.add_space(18.0);
                if let Some((version, _)) = &app.rclone {
                    ui.label(
                        RichText::new(tf("Uses rclone {version}", &[("version", version)]))
                            .font(regular(11.5))
                            .color(tk.text_faint),
                    );
                }
            });
        });
}

/// The page to add one more account.
fn add_account(app: &mut App, ui: &mut Ui) {
    page_header(
        ui,
        t("Add account"),
        t("Each account syncs to a folder of its own in ~/DriveCraft."),
        |_| {},
    );
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        card(ui, |ui| {
            if shows_providers(app) {
                card_title(ui, icons::CLOUD, t("Select your cloud"), None);
                ui.add_space(12.0);
            }
            sign_in(app, ui);
        });
        ui.add_space(14.0);
        official_app_steps(ui);
    });
}

/// True when `sign_in` shows the provider buttons: no sign-in to a new
/// account runs, and no form of a new account is open.
fn shows_providers(app: &App) -> bool {
    let sign_in_runs = !app.sign_in.is_idle() && app.sign_in.account().is_none();
    let password = app
        .password_form
        .as_ref()
        .is_some_and(|f| f.account.is_none());
    let keys = app.keys_form.as_ref().is_some_and(|f| f.account.is_none());
    !sign_in_runs && app.add_field.is_none() && !password && !keys
}

/// One sign-in button for each provider, in one row if they fit, or the
/// form of the provider that the user selected, or the progress of a
/// sign-in. The form and the progress replace the buttons: with many
/// providers, a form under the buttons was outside the window.
fn sign_in(app: &mut App, ui: &mut Ui) {
    if !app.sign_in.is_idle() && app.sign_in.account().is_none() {
        sign_in_step(app, ui);
        return;
    }
    if !shows_providers(app) {
        // Each form shows only for a new account (`account` None).
        provider_field(app, ui);
        if app
            .password_form
            .as_ref()
            .is_some_and(|f| f.account.is_none())
        {
            password_form(app, ui);
        }
        if app.keys_form.as_ref().is_some_and(|f| f.account.is_none()) {
            keys_form(app, ui);
        }
        return;
    }
    let gap = 10.0;
    let mut providers: Vec<_> = available_providers().collect();
    providers.sort_by_key(|p| p.label.to_lowercase());
    // As many in a row as fit, in rows of the same length (4 + 3, not 6 + 1).
    let fit = ((ui.available_width() + gap) / (150.0 + gap)) as usize;
    let n = providers.len().max(1);
    let rows = n.div_ceil(fit.clamp(1, n));
    let columns = n.div_ceil(rows);
    let width = ((ui.available_width() - gap * (columns - 1) as f32) / columns as f32).floor();
    for row in providers.chunks(columns) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for p in row {
                if !widgets::provider_button(ui, width, p.label).clicked() {
                    continue;
                }
                app.add_error = None;
                app.add_field = None;
                app.password_form = None;
                app.keys_form = None;
                if matches!(
                    p.sign_in,
                    SignIn::Keys
                        | SignIn::ApiKey { .. }
                        | SignIn::AppPassword { .. }
                        | SignIn::Share { .. }
                        | SignIn::OwnClient { .. }
                ) {
                    app.keys_form = Some(KeysForm::new(p.id, None));
                } else if matches!(p.sign_in, SignIn::Password { .. } | SignIn::SshKey { .. }) {
                    app.password_form = Some(PasswordForm {
                        provider: p.id.to_string(),
                        account: None,
                        user: String::new(),
                        password: String::new(),
                        server: String::new(),
                        folder: match p.sign_in {
                            SignIn::SshKey { .. } => drivecraft_core::sftp::DEFAULT_FOLDER.into(),
                            _ => String::new(),
                        },
                        code: String::new(),
                    });
                } else if p.field.is_some() {
                    app.add_field = Some((p.id.to_string(), String::new()));
                } else {
                    start_adding(app);
                    app.engine.send(Command::AddAccount {
                        provider: p.id.into(),
                        value: None,
                    });
                }
            }
        });
        ui.add_space(gap - ui.spacing().item_spacing.y);
    }
    add_error(app, ui);
}

/// The app sends a sign-in to a new account: the next error without an
/// account is about it (`App::adding`).
fn start_adding(app: &mut App) {
    app.adding = true;
    app.add_error = None;
}

/// The error of the last sign-in to a new account, under the provider
/// buttons. Without it, a failed sign-in only shows the buttons again.
fn add_error(app: &App, ui: &mut Ui) {
    let Some(e) = &app.add_error else {
        return;
    };
    let tk = Tokens::of(ui);
    ui.add_space(4.0);
    ui.horizontal_top(|ui| {
        ui.label(
            RichText::new(icons::TRIANGLE_ALERT)
                .font(icon_font(16.0))
                .color(tk.danger),
        );
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(e).font(regular(12.5)).color(tk.danger)).wrap());
    });
}

/// Starts a new sign-in to an account. A browser provider starts at once;
/// a password provider opens the password form. The account page shows
/// the progress.
fn start_sign_in_again(app: &mut App, account: &Account) {
    app.page = Page::Account(account.id.clone());
    app.add_field = None;
    app.password_form = None;
    app.keys_form = None;
    match provider(&account.provider).map(|p| &p.sign_in) {
        Some(
            SignIn::Keys
            | SignIn::ApiKey { .. }
            | SignIn::AppPassword { .. }
            | SignIn::Share { .. }
            | SignIn::OwnClient { .. },
        ) => {
            app.keys_form = Some(KeysForm::new(&account.provider, Some(account.id.clone())));
        }
        Some(SignIn::Password { .. } | SignIn::SshKey { .. }) => {
            app.password_form = Some(PasswordForm {
                provider: account.provider.clone(),
                account: Some(account.id.clone()),
                user: String::new(),
                password: String::new(),
                server: String::new(),
                folder: String::new(),
                code: String::new(),
            });
        }
        _ => app.engine.send(Command::SignInAgain(account.id.clone())),
    }
}

/// Why an account must sign in again, for a provider that signs in with a
/// key or a password that DriveCraft keeps. None for the other providers: they
/// end the sign-in themselves.
fn key_does_not_work(provider_id: &str) -> Option<&'static str> {
    Some(match provider(provider_id).map(|p| &p.sign_in) {
        Some(SignIn::Keys) => t(
            "The access key does not work. The sync of this account waits until \
             you sign in again with a new key.",
        ),
        Some(SignIn::SshKey { .. }) => t(
            "The server does not accept the key of this computer. The sync of \
             this account waits until you sign in again.",
        ),
        Some(SignIn::ApiKey { .. }) => t(
            "The API key does not work. The sync of this account waits until \
             you sign in again with a new key.",
        ),
        Some(SignIn::AppPassword { .. }) => t(
            "The app password does not work. The sync of this account waits \
             until you sign in again with a new app password.",
        ),
        Some(SignIn::Share { .. }) => t(
            "The server does not accept the password. The sync of this account waits \
             until you sign in again.",
        ),
        _ => return None,
    })
}

/// On the account page: the request to sign in again, and its progress.
fn sign_in_again_card(app: &mut App, ui: &mut Ui, account: &Account) {
    let id = account.id.as_str();
    let running = !app.sign_in.is_idle() && app.sign_in.account() == Some(id);
    let form = app
        .password_form
        .as_ref()
        .is_some_and(|f| f.account.as_deref() == Some(id));
    let keys = app
        .keys_form
        .as_ref()
        .is_some_and(|f| f.account.as_deref() == Some(id));
    let form = form || keys;
    if !account.needs_sign_in && !running && !form {
        return;
    }
    let label = provider_label(&account.provider);
    let subtitle = if account.needs_sign_in {
        match key_does_not_work(&account.provider) {
            Some(text) => text.to_string(),
            None => tf(
                "{provider} ended the sign-in. DriveCraft does not sync this account until you \
                 sign in again.",
                &[("provider", label)],
            ),
        }
    } else {
        tf("Sign in to {provider} again.", &[("provider", label)])
    };
    card(ui, |ui| {
        widgets::text_and_actions(
            ui,
            Align::Center,
            |ui| card_title(ui, icons::CLOUD_ALERT, t("Sign in again"), Some(&subtitle)),
            |ui, ()| {
                if !running
                    && !form
                    && primary(ui, app.sign_in.is_idle(), t("Sign in again")).clicked()
                {
                    start_sign_in_again(app, account);
                }
            },
        );
        if running {
            ui.add_space(12.0);
            sign_in_step(app, ui);
        } else if keys {
            ui.add_space(8.0);
            keys_form(app, ui);
        } else if form {
            ui.add_space(8.0);
            password_form(app, ui);
        }
    });
    ui.add_space(14.0);
}

/// The step of the sign-in that runs: a spinner (with Cancel while it
/// waits for the browser), or the question of the provider.
fn sign_in_step(app: &mut App, ui: &mut Ui) {
    let tk = Tokens::of(ui);
    let text = match app.sign_in.clone() {
        SignInStep::Idle => return,
        SignInStep::Browser { url: Some(url), .. } => return login_page_step(ui, app, &url),
        SignInStep::Browser { .. } => t("Finish the sign-in in your browser…"),
        SignInStep::Working { .. } => t("DriveCraft signs in…"),
        SignInStep::Question {
            name, help, error, ..
        } => return sign_in_question(app, ui, &name, &help, &error),
        SignInStep::Choose {
            provider, drives, ..
        } => return choose_drive(app, ui, &provider, &drives),
    };
    ui.horizontal(|ui| {
        ui.add(egui::Spinner::new().size(18.0).color(tk.accent));
        ui.label(RichText::new(text).font(medium(13.5)).color(tk.text_dim));
    });
    // The user can close the browser page, or select the wrong provider:
    // Cancel stops the sign-in, and the provider buttons come back.
    if matches!(app.sign_in, SignInStep::Browser { .. }) {
        ui.add_space(6.0);
        if secondary(ui, true, t("Cancel")).clicked() {
            app.engine.send(Command::CancelSignIn);
        }
    }
}

/// A Login Flow sign-in (Nextcloud): the page in the browser can be closed
/// by mistake, so the user can open it again, or stop the sign-in.
fn login_page_step(ui: &mut Ui, app: &mut App, url: &str) {
    let tk = Tokens::of(ui);
    ui.horizontal(|ui| {
        ui.add(egui::Spinner::new().size(18.0).color(tk.accent));
        ui.label(
            RichText::new(t("Sign in and approve DriveCraft in your browser…"))
                .font(medium(13.5))
                .color(tk.text_dim),
        );
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if secondary(ui, true, t("Open the page again")).clicked() {
            crate::open_url(url);
        }
        if secondary(ui, true, t("Cancel")).clicked() {
            app.engine.send(Command::CancelSignIn);
        }
    });
}

/// A field with a frame, for the forms of a sign-in.
fn form_frame(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let tk = Tokens::of(ui);
    ui.add_space(4.0);
    Frame::new()
        .fill(tk.field)
        .corner_radius(CornerRadius::same(RADIUS))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            add(ui);
        });
}

/// A text field with a label above it.
fn labelled_field(ui: &mut Ui, label: &str, text: &mut String, password: bool) -> egui::Response {
    let tk = Tokens::of(ui);
    let id = ui
        .label(RichText::new(label).font(medium(13.0)).color(tk.text))
        .id;
    let width = ui.available_width().min(320.0);
    ui.add_sized(
        vec2(width, 32.0),
        egui::TextEdit::singleline(text)
            .password(password)
            .align(Align2::LEFT_CENTER),
    )
    .labelled_by(id)
}

/// A short note with an icon in a sign-in form.
fn form_note(ui: &mut Ui, icon: &str, title: &str, text: &str) {
    let tk = Tokens::of(ui);
    ui.horizontal_top(|ui| {
        ui.label(RichText::new(icon).font(icon_font(16.0)).color(tk.accent));
        ui.add_space(4.0);
        bidi::column(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new(title).font(medium(13.0)).color(tk.text));
            ui.add(
                egui::Label::new(RichText::new(text).font(regular(12.5)).color(tk.text_dim)).wrap(),
            );
        });
    });
}

/// The user name and the password of a provider with `SignIn::Password`,
/// or of an SFTP server (`SignIn::SshKey`), with its server address.
fn password_form(app: &mut App, ui: &mut Ui) {
    let Some(form) = app.password_form.as_ref() else {
        return;
    };
    let Some(p) = provider(&form.provider) else {
        return;
    };
    let (user_label, hint, code_option, ssh) = match &p.sign_in {
        SignIn::Password {
            user_label,
            hint,
            code,
            ..
        } => (*user_label, *hint, *code, false),
        SignIn::SshKey { user_label, hint } => (*user_label, *hint, None, true),
        _ => return,
    };
    // The server of an SFTP account.
    let server_field = p.field.as_ref().filter(|_| ssh);
    let label = provider_label(&form.provider).to_string();
    let computer_wins = provider(&form.provider).is_some_and(|p| p.computer_wins);
    let again = form.account.is_some();
    let tk = Tokens::of(ui);
    let mut send = false;
    let mut cancel = false;
    form_frame(ui, |ui| {
        let Some(form) = app.password_form.as_mut() else {
            return;
        };
        ui.label(
            RichText::new(tf("Sign in to {provider}", &[("provider", &label)]))
                .font(semibold(15.0))
                .color(tk.text),
        );
        ui.add(
            egui::Label::new(
                RichText::new(t(hint))
                    .font(regular(13.0))
                    .color(tk.text_dim),
            )
            .wrap(),
        );
        if computer_wins {
            form_note(
                ui,
                icons::LAPTOP,
                t("This computer has priority"),
                &format!(
                    "{} {}",
                    tf(
                        "{provider} keeps no modification times. When a file is different on \
                         this computer and online, the copy on this computer wins.",
                        &[("provider", &label)],
                    ),
                    tf(
                        "Fewer safety checks work with {provider} than with other clouds. Keep \
                         a backup of your files.",
                        &[("provider", &label)],
                    ),
                ),
            );
        }
        if ssh {
            form_note(
                ui,
                icons::KEY_ROUND,
                t("DriveCraft signs in with a key"),
                t(
                    "DriveCraft makes a key for this computer and uses your password one time \
                   to add the key to the server. Then DriveCraft deletes the password. To stop \
                   the access of this computer, remove its key from the server.",
                ),
            );
        } else {
            form_note(
                ui,
                icons::LOCK,
                t("DriveCraft does not save your password"),
                t(
                    "rclone uses your password on this computer for the sign-in only. Then DriveCraft \
                   deletes it. DriveCraft has no server, so nothing goes to DriveCraft.",
                ),
            );
        }
        ui.add_space(2.0);
        let mut enter = false;
        if !again && let Some(field) = server_field {
            let server = labelled_field(ui, t(field.label), &mut form.server, false);
            enter |= server.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add(
                egui::Label::new(
                    RichText::new(t(field.hint))
                        .font(regular(12.5))
                        .color(tk.text_dim),
                )
                .wrap(),
            );
        }
        if !again {
            let user = labelled_field(ui, t(user_label), &mut form.user, false);
            enter |= user.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        }
        // Only one folder syncs, never the whole home folder.
        if !again && ssh {
            let folder = labelled_field(ui, t("Folder on the server"), &mut form.folder, false);
            enter |= folder.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add(
                egui::Label::new(
                    RichText::new(t(
                        "DriveCraft syncs only this folder. If the folder does not exist, \
                         DriveCraft makes it. Type a folder in your home folder, for example \
                         Documents, or a full path that starts with /.",
                    ))
                    .font(regular(12.5))
                    .color(tk.text_dim),
                )
                .wrap(),
            );
        }
        let password = labelled_field(ui, t("Password"), &mut form.password, true);
        enter |= password.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if let Some((_, code_label)) = code_option {
            let code = labelled_field(ui, t(code_label), &mut form.code, false);
            enter |= code.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        }
        let server_ok = server_field.is_none_or(|f| f.accept(&form.server).is_some())
            && (!ssh || drivecraft_core::sftp::folder(&form.folder).is_some());
        let ready =
            (again || (!form.user.trim().is_empty() && server_ok)) && !form.password.is_empty();
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            send = primary(ui, ready, t("Sign in")).clicked() || (enter && ready);
            cancel = secondary(ui, true, t("Cancel")).clicked();
        });
    });
    if send && let Some(form) = app.password_form.take() {
        if form.account.is_none() {
            start_adding(app);
        }
        app.engine.send(if ssh {
            Command::SignInWithKey {
                provider: form.provider,
                account: form.account,
                server: form.server,
                user: form.user,
                password: form.password,
                folder: form.folder,
            }
        } else {
            Command::SignInWithPassword {
                provider: form.provider,
                account: form.account,
                user: form.user,
                password: form.password,
                code: form.code,
            }
        });
    } else if cancel {
        app.password_form = None;
    }
}

/// A text field of the access key form, with an example in it, and a note
/// under it when the value is not valid. Returns true when the user
/// pressed Enter in it.
fn keys_field(
    ui: &mut Ui,
    label: &str,
    text: &mut String,
    example: &str,
    password: bool,
    valid: bool,
) -> bool {
    let tk = Tokens::of(ui);
    let id = ui
        .label(RichText::new(label).font(medium(13.0)).color(tk.text))
        .id;
    let width = ui.available_width().min(320.0);
    let field = ui
        .add_sized(
            vec2(width, 32.0),
            egui::TextEdit::singleline(text)
                .password(password)
                .hint_text(example)
                .align(Align2::LEFT_CENTER),
        )
        .labelled_by(id);
    if !valid && !text.trim().is_empty() {
        ui.label(
            RichText::new(t("This value is not valid."))
                .font(regular(12.5))
                .color(tk.danger),
        );
    }
    field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

/// The server, the bucket, and the access key of S3 storage
/// (`SignIn::Keys`). An account that signs in again changes only the keys:
/// a different server or bucket would make bisync delete the local copies.
/// A provider with `SignIn::ApiKey` gets `api_key_form`, a provider with
/// `SignIn::AppPassword` gets `app_password_form`, a provider with
/// `SignIn::Share` gets `share_form`, and a provider with
/// `SignIn::OwnClient` gets `client_form`.
fn keys_form(app: &mut App, ui: &mut Ui) {
    let Some(form) = app.keys_form.as_ref() else {
        return;
    };
    match provider(&form.provider).map(|p| &p.sign_in) {
        Some(SignIn::ApiKey { hint, page, .. }) => return api_key_form(app, ui, hint, page),
        Some(SignIn::AppPassword { hint, page, .. }) => {
            return app_password_form(app, ui, hint, page);
        }
        Some(SignIn::Share { hint }) => return share_form(app, ui, hint),
        Some(SignIn::OwnClient { hint, steps }) => return client_form(app, ui, hint, steps),
        _ => {}
    }
    let label = provider_label(&form.provider).to_string();
    let again = form.account.is_some();
    let tk = Tokens::of(ui);
    let mut send = false;
    let mut cancel = false;
    form_frame(ui, |ui| {
        let Some(form) = app.keys_form.as_mut() else {
            return;
        };
        ui.label(
            RichText::new(tf("Sign in to {provider}", &[("provider", &label)]))
                .font(semibold(15.0))
                .color(tk.text),
        );
        let hint = if again {
            t("Type a new access key. The server and the bucket stay the same.")
        } else {
            t(
                "Use storage that works with the S3 protocol, for example Amazon S3, Cloudflare \
               R2, Backblaze B2, Wasabi, Hetzner, or MinIO. The bucket must exist: DriveCraft \
               does not make buckets.",
            )
        };
        ui.add(egui::Label::new(RichText::new(hint).font(regular(13.0)).color(tk.text_dim)).wrap());
        form_note(
            ui,
            icons::LOCK,
            t("DriveCraft keeps the keys on this computer"),
            t(
                "S3 has no sign-in session, so rclone needs the keys for each sync. They stay in \
               the rclone file of DriveCraft, and only your user account can read it. DriveCraft \
               has no server, so nothing goes to DriveCraft.",
            ),
        );
        ui.add_space(2.0);
        let mut enter = false;
        let mut place_ok = true;
        if !again {
            let endpoint = drivecraft_core::s3::endpoint(&form.endpoint).is_some();
            let region = drivecraft_core::s3::region(&form.region).is_some();
            let bucket = drivecraft_core::s3::bucket_path(&form.bucket).is_some();
            place_ok = endpoint && region && bucket;
            enter |= keys_field(
                ui,
                t("Server address"),
                &mut form.endpoint,
                "s3.eu-central-1.amazonaws.com",
                false,
                endpoint,
            );
            enter |= keys_field(
                ui,
                t("Region (only if your provider needs it)"),
                &mut form.region,
                "eu-central-1",
                false,
                region,
            );
            enter |= keys_field(
                ui,
                t("Bucket, and a folder in it if you want"),
                &mut form.bucket,
                t("bucket/folder"),
                false,
                bucket,
            );
        }
        let key_ok = drivecraft_core::s3::key_id(&form.key_id);
        enter |= keys_field(ui, t("Access key ID"), &mut form.key_id, "", false, key_ok);
        enter |= keys_field(ui, t("Secret access key"), &mut form.secret, "", true, true);
        let ready = place_ok && key_ok && !form.secret.trim().is_empty();
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            send = primary(ui, ready, t("Sign in")).clicked() || (enter && ready);
            cancel = secondary(ui, true, t("Cancel")).clicked();
        });
    });
    if send && let Some(form) = app.keys_form.take() {
        if form.account.is_none() {
            start_adding(app);
        }
        app.engine.send(Command::SignInWithKeys {
            provider: form.provider,
            account: form.account,
            endpoint: form.endpoint,
            region: form.region,
            bucket: form.bucket,
            key_id: form.key_id,
            secret: form.secret,
        });
    } else if cancel {
        app.keys_form = None;
    }
}

/// The API key of a provider with `SignIn::ApiKey` (pixeldrain), in
/// `KeysForm::secret`.
fn api_key_form(app: &mut App, ui: &mut Ui, hint: &str, page: &str) {
    let Some(form) = app.keys_form.as_ref() else {
        return;
    };
    let label = provider_label(&form.provider).to_string();
    let again = form.account.is_some();
    let tk = Tokens::of(ui);
    let mut send = false;
    let mut cancel = false;
    form_frame(ui, |ui| {
        let Some(form) = app.keys_form.as_mut() else {
            return;
        };
        ui.label(
            RichText::new(tf("Sign in to {provider}", &[("provider", &label)]))
                .font(semibold(15.0))
                .color(tk.text),
        );
        let hint = if again {
            t("Type a new API key.")
        } else {
            t(hint)
        };
        ui.add(egui::Label::new(RichText::new(hint).font(regular(13.0)).color(tk.text_dim)).wrap());
        if widgets::link(ui, t("Make an API key")).clicked() {
            crate::open_url(page);
        }
        form_note(
            ui,
            icons::LOCK,
            t("DriveCraft keeps the key on this computer"),
            &tf(
                "{provider} has no sign-in session, so rclone needs the API key for each sync. \
                 It stays in the rclone file of DriveCraft, and only your user account can read \
                 it. DriveCraft has no server, so nothing goes to DriveCraft.",
                &[("provider", &label)],
            ),
        );
        ui.add_space(2.0);
        let ready = drivecraft_core::pixeldrain::api_key(&form.secret);
        let enter = keys_field(ui, t("API key"), &mut form.secret, "", true, true);
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            send = primary(ui, ready, t("Sign in")).clicked() || (enter && ready);
            cancel = secondary(ui, true, t("Cancel")).clicked();
        });
    });
    if send && let Some(form) = app.keys_form.take() {
        if form.account.is_none() {
            start_adding(app);
        }
        app.engine.send(Command::SignInWithApiKey {
            provider: form.provider,
            account: form.account,
            key: form.secret,
        });
    } else if cancel {
        app.keys_form = None;
    }
}

/// The email and the app password of a provider with
/// `SignIn::AppPassword` (Koofr), in `KeysForm::key_id` and
/// `KeysForm::secret`. An account that signs in again keeps its email.
fn app_password_form(app: &mut App, ui: &mut Ui, hint: &str, page: &str) {
    let Some(form) = app.keys_form.as_ref() else {
        return;
    };
    let label = provider_label(&form.provider).to_string();
    let again = form.account.is_some();
    // The email of the account that signs in again.
    let user = form
        .account
        .as_ref()
        .and_then(|id| app.accounts().iter().find(|a| &a.id == id))
        .map(|a| a.remote_user.clone())
        .unwrap_or_default();
    let tk = Tokens::of(ui);
    let mut send = false;
    let mut cancel = false;
    form_frame(ui, |ui| {
        let Some(form) = app.keys_form.as_mut() else {
            return;
        };
        ui.label(
            RichText::new(tf("Sign in to {provider}", &[("provider", &label)]))
                .font(semibold(15.0))
                .color(tk.text),
        );
        let hint = if again {
            tf("Type a new app password for {user}.", &[("user", &user)])
        } else {
            t(hint).to_string()
        };
        ui.add(egui::Label::new(RichText::new(hint).font(regular(13.0)).color(tk.text_dim)).wrap());
        if widgets::link(ui, t("Make an app password")).clicked() {
            crate::open_url(page);
        }
        form_note(
            ui,
            icons::LOCK,
            t("DriveCraft keeps the app password on this computer"),
            &tf(
                "{provider} has no sign-in session, so rclone needs the app password for each \
                 sync. It stays in the rclone file of DriveCraft, and only your user account can read \
                 it. You can revoke it on the website of {provider} at any time.",
                &[("provider", &label)],
            ),
        );
        ui.add_space(2.0);
        let mut enter = false;
        let mut user_ok = true;
        if !again {
            user_ok = drivecraft_core::koofr::email(&form.key_id);
            enter |= keys_field(ui, t("Email"), &mut form.key_id, "", false, user_ok);
        }
        enter |= keys_field(
            ui,
            t("App password (not your account password)"),
            &mut form.secret,
            "",
            true,
            true,
        );
        let ready = user_ok && drivecraft_core::koofr::app_password(&form.secret);
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            send = primary(ui, ready, t("Sign in")).clicked() || (enter && ready);
            cancel = secondary(ui, true, t("Cancel")).clicked();
        });
    });
    if send && let Some(form) = app.keys_form.take() {
        if form.account.is_none() {
            start_adding(app);
        }
        app.engine.send(Command::SignInWithAppPassword {
            provider: form.provider,
            account: form.account,
            user: form.key_id,
            password: form.secret,
        });
    } else if cancel {
        app.keys_form = None;
    }
}

/// The network share of `SignIn::Share` (SMB): the server is in
/// `KeysForm::endpoint`, the share in `KeysForm::bucket`, the user name in
/// `KeysForm::key_id`, and the password in `KeysForm::secret`. An account that
/// signs in again changes only the password.
fn share_form(app: &mut App, ui: &mut Ui, hint: &str) {
    let Some(form) = app.keys_form.as_ref() else {
        return;
    };
    let label = provider_label(&form.provider).to_string();
    let again = form.account.is_some();
    // The user of the account that signs in again.
    let user = form
        .account
        .as_ref()
        .and_then(|id| app.accounts().iter().find(|a| &a.id == id))
        .map(|a| a.remote_user.clone())
        .unwrap_or_default();
    let tk = Tokens::of(ui);
    let mut send = false;
    let mut cancel = false;
    form_frame(ui, |ui| {
        let Some(form) = app.keys_form.as_mut() else {
            return;
        };
        ui.label(
            RichText::new(tf("Sign in to {provider}", &[("provider", &label)]))
                .font(semibold(15.0))
                .color(tk.text),
        );
        let hint = if again {
            tf(
                "Type the password of {user}. The server and the share stay the same.",
                &[("user", &user)],
            )
        } else {
            t(hint).to_string()
        };
        ui.add(egui::Label::new(RichText::new(hint).font(regular(13.0)).color(tk.text_dim)).wrap());
        form_note(
            ui,
            icons::LOCK,
            t("DriveCraft keeps the password on this computer"),
            t(
                "The server asks for the password at each connection, so it stays in the rclone \
                 file of DriveCraft. Only your user account can read it. Make a separate user for \
                 DriveCraft on the server, with access to this share only. You can remove that \
                 user at any time.",
            ),
        );
        ui.add_space(2.0);
        let mut enter = false;
        let mut place_ok = true;
        if !again {
            let server = drivecraft_core::smb::server(&form.endpoint).is_some();
            let share = drivecraft_core::smb::share_path(&form.bucket).is_some();
            let user = drivecraft_core::smb::user(&form.key_id).is_some();
            place_ok = server && share && user;
            enter |= keys_field(
                ui,
                t("Server address"),
                &mut form.endpoint,
                "192.168.1.20",
                false,
                server,
            );
            enter |= keys_field(
                ui,
                t("Share, and a folder in it if you want"),
                &mut form.bucket,
                t("share/folder"),
                false,
                share,
            );
            enter |= keys_field(ui, t("User name"), &mut form.key_id, "", false, user);
        }
        enter |= keys_field(ui, t("Password"), &mut form.secret, "", true, true);
        let ready = place_ok && drivecraft_core::smb::password(&form.secret);
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            send = primary(ui, ready, t("Sign in")).clicked() || (enter && ready);
            cancel = secondary(ui, true, t("Cancel")).clicked();
        });
    });
    if send && let Some(form) = app.keys_form.take() {
        if form.account.is_none() {
            start_adding(app);
        }
        app.engine.send(Command::SignInToShare {
            provider: form.provider,
            account: form.account,
            server: form.endpoint,
            share: form.bucket,
            user: form.key_id,
            password: form.secret,
        });
    } else if cancel {
        app.keys_form = None;
    }
}

/// The client ID and the client secret of the OAuth app of the user
/// (`SignIn::OwnClient`, Google Drive), in `KeysForm::key_id` and
/// `KeysForm::secret`. Then the sign-in continues in the browser. An account
/// that signs in again keeps its app when both fields are empty. A new
/// account shows the steps to make the app; a sign-in again shows them only
/// when the user opens them.
fn client_form(app: &mut App, ui: &mut Ui, hint: &str, steps: &[Step]) {
    let Some(form) = app.keys_form.as_ref() else {
        return;
    };
    let label = provider_label(&form.provider).to_string();
    let again = form.account.is_some();
    let tk = Tokens::of(ui);
    let mut send = false;
    let mut cancel = false;
    form_frame(ui, |ui| {
        let Some(form) = app.keys_form.as_mut() else {
            return;
        };
        ui.label(
            RichText::new(tf("Sign in to {provider}", &[("provider", &label)]))
                .font(semibold(15.0))
                .color(tk.text),
        );
        let hint = if again {
            t(
                "To use a different Google app, type its client ID and client secret. To keep \
               your Google app, leave both fields empty.",
            )
        } else {
            t(hint)
        };
        ui.add(egui::Label::new(RichText::new(hint).font(regular(13.0)).color(tk.text_dim)).wrap());
        if again {
            egui::CollapsingHeader::new(
                RichText::new(t("How to make a Google app"))
                    .font(medium(13.0))
                    .color(tk.text),
            )
            .default_open(false)
            .show(ui, |ui| outside_steps(ui, steps));
        } else {
            outside_steps(ui, steps);
        }
        form_note(
            ui,
            icons::LOCK,
            t("DriveCraft keeps the client secret on this computer"),
            t(
                "rclone needs the client ID and the client secret each time it renews the \
                 sign-in. They stay in the rclone file of DriveCraft, and only your user account \
                 can read it. DriveCraft has no server, so nothing goes to DriveCraft.",
            ),
        );
        ui.add_space(2.0);
        let id_ok = drivecraft_core::google::client_id(&form.key_id);
        let secret_ok = drivecraft_core::google::client_secret(&form.secret);
        let empty = form.key_id.trim().is_empty() && form.secret.trim().is_empty();
        let mut enter = keys_field(
            ui,
            t("Client ID"),
            &mut form.key_id,
            "123456789012-abc.apps.googleusercontent.com",
            false,
            id_ok,
        );
        enter |= keys_field(ui, t("Client secret"), &mut form.secret, "", true, true);
        let ready = (id_ok && secret_ok) || (again && empty);
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            send = primary(ui, ready, t("Sign in")).clicked() || (enter && ready);
            cancel = secondary(ui, true, t("Cancel")).clicked();
        });
    });
    if send && let Some(form) = app.keys_form.take() {
        if form.account.is_none() {
            start_adding(app);
        }
        app.engine.send(Command::SignInWithClient {
            provider: form.provider,
            account: form.account,
            client_id: form.key_id,
            client_secret: form.secret,
        });
    } else if cancel {
        app.keys_form = None;
    }
}

/// Numbered steps that the user does outside DriveCraft, each with a link
/// to its page.
fn outside_steps(ui: &mut Ui, steps: &[Step]) {
    let tk = Tokens::of(ui);
    ui.add_space(2.0);
    for (n, step) in steps.iter().enumerate() {
        ui.horizontal_top(|ui| {
            ui.add_sized(
                vec2(18.0, 18.0),
                egui::Label::new(
                    RichText::new(format!("{}.", n + 1))
                        .font(medium(13.0))
                        .color(tk.text),
                ),
            );
            bidi::column(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add(
                    egui::Label::new(
                        RichText::new(t(step.text))
                            .font(regular(13.0))
                            .color(tk.text),
                    )
                    .wrap(),
                );
                if let Some(page) = step.page
                    && widgets::link(ui, t("Open the page")).clicked()
                {
                    crate::open_url(page);
                }
            });
        });
        ui.add_space(4.0);
    }
}

/// A question of the provider during a sign-in, for example the code that
/// Apple shows on the devices of the user.
fn sign_in_question(app: &mut App, ui: &mut Ui, name: &str, help: &str, error: &str) {
    let tk = Tokens::of(ui);
    let (title, text) = if name == "config_2fa" {
        (
            t("Type the code"),
            t(
                "Apple shows a code on your iPhone, iPad, or Mac. Type the code here. \
               If you have no device, type sms to get the code in a text message.",
            )
            .to_string(),
        )
    } else {
        (t("Answer the question"), help.trim().to_string())
    };
    let mut send = false;
    let mut cancel = false;
    form_frame(ui, |ui| {
        widgets::setting_label(ui, title, &text);
        if !error.is_empty() {
            ui.label(RichText::new(error).font(regular(12.5)).color(tk.danger));
        }
        let field = labelled_field(ui, t("Answer"), &mut app.sign_in_answer, false);
        let ready = !app.sign_in_answer.trim().is_empty();
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            send = primary(ui, ready, t("Continue")).clicked() || (enter && ready);
            cancel = secondary(ui, true, t("Cancel")).clicked();
        });
    });
    if send {
        let answer = std::mem::take(&mut app.sign_in_answer);
        app.engine.send(Command::SignInAnswer(answer));
    } else if cancel {
        app.sign_in_answer.clear();
        app.engine.send(Command::CancelSignIn);
    }
}

/// The account has more than one drive (kDrive, OneDrive): one button for
/// each.
fn choose_drive(
    app: &mut App,
    ui: &mut Ui,
    provider: &str,
    drives: &[drivecraft_core::signin::Drive],
) {
    let mut chosen = None;
    let mut cancel = false;
    form_frame(ui, |ui| {
        widgets::setting_label(
            ui,
            t("Choose a drive"),
            &tf(
                "Your {provider} account has more than one drive. Choose the drive that \
               syncs with this computer. To sync one more drive, add the account again.",
                &[("provider", provider_label(provider))],
            ),
        );
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            for d in drives {
                // Two drives with the same name show their IDs.
                let same = drives.iter().filter(|o| o.name == d.name).count() > 1;
                let text = if same {
                    format!("{} ({})", d.name, d.id)
                } else {
                    d.name.clone()
                };
                if secondary(ui, true, &text).clicked() {
                    chosen = Some(d.id.clone());
                }
            }
        });
        ui.add_space(2.0);
        cancel = secondary(ui, true, t("Cancel")).clicked();
    });
    if let Some(id) = chosen {
        app.engine.send(Command::SignInChoice(id));
    } else if cancel {
        app.engine.send(Command::CancelSignIn);
    }
}

/// The value that a provider needs before the sign-in, for example the
/// server address of Nextcloud.
fn provider_field(app: &mut App, ui: &mut Ui) {
    let tk = Tokens::of(ui);
    let Some((id, _)) = &app.add_field else {
        return;
    };
    let Some(field) = provider(id).and_then(|p| p.field.as_ref()) else {
        return;
    };
    let label = provider_label(id).to_string();
    let mut send = None;
    let mut cancel = false;
    ui.add_space(4.0);
    Frame::new()
        .fill(tk.field)
        .corner_radius(CornerRadius::same(RADIUS))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let Some((_, value)) = app.add_field.as_mut() else {
                return;
            };
            ui.label(
                RichText::new(tf("Sign in to {provider}", &[("provider", &label)]))
                    .font(semibold(15.0))
                    .color(tk.text),
            );
            ui.add_space(6.0);
            let valid = field.accept(value);
            widgets::text_and_actions(
                ui,
                Align::Center,
                |ui| widgets::setting_label(ui, t(field.label), t(field.hint)),
                |ui, title| {
                    if primary(ui, valid.is_some(), t("Sign in")).clicked() {
                        send = valid.clone();
                    }
                    if secondary(ui, true, t("Cancel")).clicked() {
                        cancel = true;
                    }
                    let edit = ui
                        .add_sized(
                            vec2(if field.key == "url" { 220.0 } else { 140.0 }, 32.0),
                            egui::TextEdit::singleline(value).align(Align2::LEFT_CENTER),
                        )
                        .labelled_by(title);
                    if edit.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        && valid.is_some()
                    {
                        send = valid;
                    }
                },
            );
        });
    if let Some(value) = send
        && let Some((provider, _)) = app.add_field.take()
    {
        start_adding(app);
        app.engine.send(Command::AddAccount {
            provider,
            value: Some(value),
        });
    } else if cancel {
        app.add_field = None;
    }
}

/// The safe order of steps for a user who stops using the official app of
/// a provider. The README has the same steps.
fn official_app_steps(ui: &mut Ui) {
    let tk = Tokens::of(ui);
    card(ui, |ui| {
        ui.with_layout(bidi::column_layout(ui), |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(
                RichText::new(t("Do you use the official app of your cloud?"))
                    .font(semibold(13.5))
                    .color(tk.text),
            );
            for (n, step) in [
                t("Wait until the app shows that your files are up to date."),
                t("In its settings, sign out, or unlink this computer."),
                t("Uninstall the app."),
            ]
            .iter()
            .enumerate()
            {
                ui.label(
                    RichText::new(format!("{}. {step}", n + 1))
                        .font(regular(12.5))
                        .color(tk.text_dim),
                );
            }
            ui.label(
                RichText::new(t("Do not copy or move files from the folder of that app. \
                     DriveCraft downloads your files from the cloud."))
                .font(medium(12.5))
                .color(tk.text),
            );
        });
    });
}

pub fn fatal(_app: &mut App, ui: &mut Ui, err: &str) {
    let tk = Tokens::of(ui);
    egui::CentralPanel::default()
        .frame(Frame::new().fill(tk.chrome))
        .show(ui, |ui| {
            centered(ui, 460.0, |ui| {
                widgets::icon_circle(ui, icons::TRIANGLE_ALERT, 64.0, tk.danger, tk.danger_soft);
                ui.add_space(14.0);
                ui.label(
                    RichText::new(t("DriveCraft cannot start"))
                        .font(semibold(22.0))
                        .color(tk.text),
                );
                ui.add_space(6.0);
                ui.label(RichText::new(err).font(regular(13.0)).color(tk.text_dim));
                ui.add_space(6.0);
                ui.label(
                    RichText::new(t(
                        "The installation is not complete. Install DriveCraft again.",
                    ))
                    .font(regular(13.0))
                    .color(tk.text_dim),
                );
            });
        });
}

/// Puts a column of fixed width in the center of the available space.
fn centered(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    // Content that is higher than the window (a small screen, a large
    // display scale, an open sign-in form) scrolls.
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let avail = ui.available_rect_before_wrap();
        // Measure the content height in a first pass, then center it.
        let id = ui.scope_id().with("centered-height");
        let height: f32 = ui.ctx().data(|d| d.get_temp(id)).unwrap_or(400.0);
        let top = avail.top() + ((avail.height() - height) / 2.0).max(24.0);
        let rect = Rect::from_min_size(
            pos2(avail.center().x - width / 2.0, top),
            vec2(width, avail.height()),
        );
        // `scope_builder` allocates the content in the scroll area, so the
        // scroll area knows its height.
        let used = ui
            .scope_builder(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::Center)),
                |child| {
                    child.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                    add(child);
                    child.min_rect().height()
                },
            )
            .inner;
        ui.add_space(24.0);
        if (used - height).abs() > 1.0 {
            ui.ctx().data_mut(|d| d.insert_temp(id, used));
            ui.ctx().request_repaint();
        }
    });
}
