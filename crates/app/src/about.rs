//! The About dialog, with the layout of the About dialog of PhotoCraft: the
//! tabs About, Contributors, and Licenses.
//!
//! Settings, the tray menu, and the application menu of macOS open it
//! (`App::about`).

use drivecraft_core::i18n::{t, tf};
use eframe::egui::{
    self, Align, CornerRadius, CursorIcon, Frame, Id, Margin, RichText, Sense, Stroke, Ui, vec2,
};

use crate::theme::{RADIUS_LG, Tokens, medium, regular, semibold};
use crate::{App, bidi, open_url, widgets};

const WIDTH: f32 = 460.0;
/// The height of the tallest tab, so that the dialog keeps its size.
const TAB_HEIGHT: f32 = 184.0;

const WEBSITE: &str = "https://drivecraft.fabrizioballiano.com/";
const GITHUB: &str = "https://github.com/fballiano/drivecraft";
const ISSUES: &str = "https://github.com/fballiano/drivecraft/issues";
const ALL_CONTRIBUTORS: &str = "https://github.com/fballiano/drivecraft/graphs/contributors";
const SPONSOR: &str = "https://github.com/sponsors/fballiano";
const ARTCRAFT: &str = "https://getartcraft.com";

/// The people with commits in DriveCraft: the name and the GitHub user.
const CONTRIBUTORS: [(&str, &str); 4] = [
    ("Fabrizio Balliano", "fballiano"),
    ("Adel Alghamdi", "adelss12"),
    ("KietNT", "TanNhatCMS"),
    ("Moksh Verma", "MokshVerma"),
];

/// DriveCraft and the main projects in it: the name, the license, and the
/// page. `ATTRIBUTION.md` has the full list.
const LICENSES: [(&str, &str, &str); 7] = [
    ("DriveCraft", "MIT / Apache 2.0", GITHUB),
    ("rclone", "MIT", "https://rclone.org"),
    ("egui", "MIT / Apache 2.0", "https://github.com/emilk/egui"),
    (
        "craft-libs",
        "MIT / Apache 2.0",
        "https://github.com/storytold/craft-libs",
    ),
    ("Inter", "SIL OFL 1.1", "https://github.com/rsms/inter"),
    (
        "Noto Sans Arabic",
        "SIL OFL 1.1",
        "https://github.com/notofonts/arabic",
    ),
    ("Lucide", "ISC", "https://github.com/lucide-icons/lucide"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AboutTab {
    About,
    Contributors,
    Licenses,
}

/// Shows the dialog while `App::about` has a tab.
pub fn dialog(app: &mut App, ui: &mut Ui) {
    let Some(mut tab) = app.about else {
        return;
    };
    let tk = Tokens::of(ui);
    let mut close = false;
    let frame = Frame::new()
        .fill(tk.card)
        .stroke(Stroke::new(1.0, tk.card_border))
        .corner_radius(CornerRadius::same(RADIUS_LG))
        .inner_margin(Margin::same(24));
    let modal = egui::Modal::new(Id::unique("about"))
        .frame(frame)
        .show(ui.ctx(), |ui| {
            bidi::page(ui, |ui| {
                ui.set_width(WIDTH);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.label(
                    RichText::new(t("About DriveCraft"))
                        .font(semibold(18.0))
                        .color(tk.text),
                );
                widgets::separator(ui);
                tabs(ui, tk, &mut tab);
                ui.add_space(4.0);
                let top = ui.cursor().top();
                match tab {
                    AboutTab::About => about(app, ui, tk),
                    AboutTab::Contributors => contributors(ui),
                    AboutTab::Licenses => licenses(ui, tk),
                }
                let used = ui.cursor().top() - top;
                ui.add_space((TAB_HEIGHT - used).max(0.0));
                ui.with_layout(bidi::end_layout(ui, Align::Center), |ui| {
                    close = widgets::secondary(ui, true, t("Close")).clicked();
                });
            })
        });
    app.about = (!close && !modal.should_close()).then_some(tab);
}

/// The tabs: a line is under the selected one.
fn tabs(ui: &mut Ui, tk: &Tokens, selected: &mut AboutTab) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        for (tab, label) in [
            (AboutTab::About, t("About")),
            (AboutTab::Contributors, t("Contributors")),
            (AboutTab::Licenses, t("Licenses")),
        ] {
            let on = tab == *selected;
            let color = if on { tk.text } else { tk.text_dim };
            let galley = ui
                .painter()
                .layout_no_wrap(label.to_string(), medium(13.5), color);
            let size = galley.size() + vec2(0.0, 8.0);
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, label));
            ui.painter().galley(rect.min, galley, color);
            if on || resp.hovered() || resp.has_focus() {
                let line = if on { tk.accent_text } else { tk.text_faint };
                ui.painter()
                    .hline(rect.x_range(), rect.bottom() - 1.0, Stroke::new(2.0, line));
            }
            if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                *selected = tab;
            }
        }
    });
}

fn about(app: &mut App, ui: &mut Ui, tk: &Tokens) {
    let icon = app.app_icon(ui.ctx());
    ui.vertical_centered(|ui| {
        ui.add(egui::Image::new(&icon).fit_to_exact_size(vec2(72.0, 72.0)));
        ui.label(
            RichText::new(t(
                "An open source client for your cloud storage, written in Rust.",
            ))
            .font(regular(13.5))
            .color(tk.text),
        );
        // The user can select this text, and copy it into a report.
        ui.label(
            RichText::new(versions(app))
                .font(regular(12.5))
                .color(tk.text_dim),
        );
    });
    ui.add_space(8.0);
    links(
        ui,
        &[
            (t("Website"), WEBSITE),
            ("GitHub", GITHUB),
            (t("Report a problem"), ISSUES),
            (t("Sponsor"), SPONSOR),
            ("ArtCraft", ARTCRAFT),
        ],
    );
}

/// The versions of DriveCraft and rclone, and the GPU backend.
fn versions(app: &App) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let mut text = match &app.rclone {
        Some((rclone, _)) => tf(
            "DriveCraft {version} · bundled rclone {rclone}",
            &[("version", version), ("rclone", rclone)],
        ),
        // The engine did not start.
        None => format!("DriveCraft {version}"),
    };
    if let Some(gpu) = app.gpu_name {
        text.push_str(&format!(" · {gpu}"));
    }
    text
}

/// Centered links. A long language needs more than one row.
fn links(ui: &mut Ui, items: &[(&str, &str)]) {
    const GAP: f32 = 18.0;
    let width = |ui: &Ui, text: &str| {
        ui.painter()
            .layout_no_wrap(text.to_string(), medium(12.5), egui::Color32::WHITE)
            .size()
            .x
    };
    let mut rows: Vec<(f32, Vec<(&str, &str)>)> = Vec::new();
    for item in items {
        let w = width(ui, item.0);
        match rows.last_mut() {
            Some((used, row)) if *used + GAP + w <= ui.available_width() => {
                *used += GAP + w;
                row.push(*item);
            }
            _ => rows.push((w, vec![*item])),
        }
    }
    // Each row is as wide as its links, so its parent can center it.
    let start = bidi::start_layout(ui, Align::Center);
    ui.vertical_centered(|ui| {
        for (used, row) in rows {
            ui.allocate_ui_with_layout(vec2(used.ceil(), 16.0), start, |ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for (label, url) in row {
                    link(ui, label, url);
                }
            });
        }
    });
}

fn link(ui: &mut Ui, label: &str, url: &str) {
    if widgets::link(ui, label).on_hover_text(url).clicked() {
        open_url(url);
    }
}

fn contributors(ui: &mut Ui) {
    for (name, user) in CONTRIBUTORS {
        link(ui, name, &format!("https://github.com/{user}"));
    }
    ui.add_space(8.0);
    link(ui, t("All contributors on GitHub"), ALL_CONTRIBUTORS);
}

fn licenses(ui: &mut Ui, tk: &Tokens) {
    // A row is as high as its text, not as a button.
    ui.spacing_mut().interact_size.y = 16.0;
    for (name, license, url) in LICENSES {
        ui.horizontal(|ui| {
            link(ui, name, url);
            ui.with_layout(bidi::end_layout(ui, Align::Center), |ui| {
                ui.label(
                    RichText::new(license)
                        .font(regular(12.5))
                        .color(tk.text_dim),
                );
            });
        });
    }
}
