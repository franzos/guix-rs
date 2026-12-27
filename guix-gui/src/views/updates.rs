//! Updates tab — one "Update everything" action, with the per-scope
//! fetch + apply pairs behind Advanced. See NOTES.md "The two catalogs".

use std::path::{Path, PathBuf};

use iced::widget::{button, column, container, row, scrollable, text, tooltip, Column, Space};
use iced::{Alignment, Element, Length};

use crate::app::{App, Message, PendingReconfigure, PrivilegedHelp, PrivilegedHelpReason};
use crate::operation_subscription::OpKind;
use crate::settings::{is_broad_load_path, Tab};
use crate::styles::{self, BOLD, MONO, MUTED};
use crate::util::{humanize_age, short_hash};

pub fn view(app: &App) -> Element<'_, Message> {
    let busy = app.active_op.is_some();
    let source = app.settings.source_config_path.as_deref();
    let header = App::view_header(crate::t!("updates-title"), None);

    let mut sections: Column<'_, Message> = Column::new().spacing(16).width(Length::Fill);
    if let Some(help) = app.updates.privileged_help.as_ref() {
        sections = sections.push(privileged_help_card(app, help));
    }
    sections = sections.push(update_all_section(app, busy));
    sections = sections.push(advanced_toggle(app));
    if app.updates.show_advanced {
        sections = sections.push(user_packages_section(app, busy));
        sections = sections.push(system_section(app, source, busy));
    }

    let body = column![header, sections]
        .spacing(8)
        .padding(iced::padding::right(12).bottom(8));
    scrollable(body).height(Length::Fill).into()
}

/// Prominent, dismissible help for a privileged op that either failed to
/// start or was triggered without a detected polkit agent. Shows the
/// equivalent manual `sudo` command so the user can fall back to a terminal.
fn privileged_help_card<'a>(app: &'a App, help: &'a PrivilegedHelp) -> Element<'a, Message> {
    let explanation = match &help.reason {
        PrivilegedHelpReason::NoAgentWarning => crate::t!("updates-privileged-help-no-agent"),
        PrivilegedHelpReason::Failed(e) => {
            crate::t!("updates-privileged-help-failed", error = e.clone())
        }
    };
    let command = match help.kind {
        OpKind::Reconfigure => {
            let load = app
                .auto_load_path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<parent of config>".into());
            let cfg = app
                .settings
                .source_config_path
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<set source config>".into());
            crate::t!(
                "updates-privileged-help-cmd-reconfigure",
                load = load,
                cfg = cfg
            )
        }
        _ => crate::t!("updates-privileged-help-cmd-pull"),
    };

    let dismiss = button(text(crate::t!("common-dismiss")).size(12))
        .padding([6, 12])
        .style(styles::btn_ghost)
        .on_press(Message::DismissPrivilegedHelp);
    let heading_row = row![
        text(crate::t!("updates-privileged-help-heading"))
            .size(15)
            .font(BOLD)
            .color(styles::WARNING),
        Space::new().width(Length::Fill),
        dismiss,
    ]
    .align_y(Alignment::Center);

    let inner = column![
        heading_row,
        text(explanation).size(13).color(styles::TEXT),
        text(crate::t!("updates-privileged-help-cmd-label"))
            .size(12)
            .color(MUTED),
        text(command).size(13).font(MONO),
    ]
    .spacing(8);

    container(inner)
        .padding(16)
        .width(Length::Fill)
        .style(styles::card)
        .into()
}

/// True once we know the user has never fetched a catalog of their own.
pub fn never_updated(app: &App) -> bool {
    app.updates.mtimes.loaded && app.updates.mtimes.user_pull.is_none()
}

pub fn update_all_button<'a>(busy: bool) -> Element<'a, Message> {
    button(text(crate::t!("updates-all-button")).size(13))
        .padding([8, 16])
        .style(styles::btn_primary)
        .on_press_maybe(if busy {
            None
        } else {
            Some(Message::UpdateAllClicked)
        })
        .into()
}

/// What the root step of "Update everything" loads. `None` when the run
/// has no root step.
pub fn root_step<'a>(app: &App) -> Option<Element<'a, Message>> {
    let config = app.settings.source_config_path.as_ref()?;
    let load_paths = app.settings.effective_load_paths();
    let mut col: Column<'a, Message> = column![
        text(crate::t!("root-step-title")).size(12).color(MUTED),
        text(crate::t!(
            "root-step-config",
            path = config.display().to_string()
        ))
        .size(12),
    ]
    .spacing(4);
    for p in &load_paths {
        col = col.push(
            text(crate::t!(
                "root-step-load-path",
                path = p.display().to_string()
            ))
            .size(12),
        );
    }
    if let Some(notes) = load_path_notes(&load_paths, app.home_dir.as_deref()) {
        col = col.push(notes);
    }
    Some(col.into())
}

pub fn load_path_notes<'a>(paths: &[PathBuf], home: Option<&Path>) -> Option<Element<'a, Message>> {
    if paths.is_empty() {
        return None;
    }
    let mut col: Column<'a, Message> = column![text(crate::t!("load-paths-runs-as-root"))
        .size(12)
        .color(MUTED)]
    .spacing(4);
    for p in paths.iter().filter(|p| is_broad_load_path(p, home)) {
        col = col.push(
            text(crate::t!(
                "load-paths-broad-warning",
                path = p.display().to_string()
            ))
            .size(12)
            .color(styles::WARNING),
        );
    }
    Some(col.into())
}

fn update_all_section<'a>(app: &'a App, busy: bool) -> Element<'a, Message> {
    let blurb = if never_updated(app) {
        crate::t!("updates-all-blurb-never")
    } else {
        crate::t!("updates-all-blurb")
    };
    let mut body: Column<'a, Message> = column![text(blurb).size(13).color(MUTED)].spacing(10);
    body = body.push(root_step(app).unwrap_or_else(|| {
        text(crate::t!("updates-all-no-system"))
            .size(12)
            .color(MUTED)
            .into()
    }));
    body = body.push(update_all_button(busy));
    section_card(crate::t!("updates-all-title"), body.into())
}

fn advanced_toggle<'a>(app: &'a App) -> Element<'a, Message> {
    let label = if app.updates.show_advanced {
        crate::t!("updates-advanced-hide")
    } else {
        crate::t!("updates-advanced-show")
    };
    button(text(label).size(12))
        .padding([6, 12])
        .style(styles::btn_ghost)
        .on_press(Message::ToggleAdvancedUpdates)
        .into()
}

fn user_packages_section<'a>(app: &'a App, busy: bool) -> Element<'a, Message> {
    let blurb: Element<'a, Message> = text(crate::t!("updates-your-packages-blurb"))
        .size(13)
        .color(MUTED)
        .into();

    let summary = user_summary(app);

    let fetch_btn = primary_button(
        crate::t!("updates-fetch-latest"),
        "guix pull",
        Message::FetchUserCatalogClicked,
        busy,
        false,
    );
    let apply_btn = primary_button(
        crate::t!("updates-update-my-packages"),
        "guix package -u",
        Message::UpgradeClicked,
        busy,
        true,
    );
    let actions = row![fetch_btn, apply_btn].spacing(8);

    let body = column![blurb, summary, actions].spacing(10);
    section_card(crate::t!("updates-your-packages"), body.into())
}

fn system_section<'a>(app: &'a App, source: Option<&'a Path>, busy: bool) -> Element<'a, Message> {
    let blurb: Element<'a, Message> = text(crate::t!("updates-system-blurb"))
        .size(13)
        .color(MUTED)
        .into();

    let summary = system_summary(app);

    let source_display: Element<'a, Message> = match source {
        Some(p) => text(crate::t!(
            "updates-source-config",
            path = p.display().to_string()
        ))
        .size(12)
        .color(MUTED)
        .into(),
        None => text(crate::t!("updates-source-config-unset"))
            .size(12)
            .color(MUTED)
            .into(),
    };
    let open_system = button(text(crate::t!("common-open-settings")).size(12))
        .padding([6, 12])
        .style(styles::btn_ghost)
        .on_press(Message::TabSelected(Tab::System));
    let source_row = row![source_display, open_system]
        .spacing(10)
        .align_y(iced::Alignment::Center);

    let fetch_btn = primary_button(
        crate::t!("updates-fetch-system"),
        "pkexec guix pull",
        Message::FetchSystemCatalogClicked,
        busy,
        false,
    );

    let action_area: Element<'a, Message> =
        if let Some(pending) = app.system.pending_reconfigure.as_ref() {
            confirm_reconfigure_card(pending, app.home_dir.as_deref()).into()
        } else {
            let apply_on_press: Option<Message> = if source.is_some() && !busy {
                Some(Message::ReconfigureClicked)
            } else {
                None
            };
            let apply_inner = button(text(crate::t!("updates-update-system")).size(13))
                .padding([8, 16])
                .style(styles::btn_primary)
                .on_press_maybe(apply_on_press);
            let apply_btn: Element<'a, Message> = tooltip(
                apply_inner,
                container(text(crate::t!("updates-update-system-tip")))
                    .padding(6)
                    .style(styles::card_flat),
                tooltip::Position::Top,
            )
            .into();
            row![fetch_btn, apply_btn].spacing(8).into()
        };

    let body = column![blurb, summary, source_row, action_area].spacing(10);
    section_card(crate::t!("updates-system"), body.into())
}

/// Confirmation card for `pkexec guix system reconfigure`. Lists the
/// config and every `-L` load path so the user authorises each
/// root-loaded module path explicitly.
fn confirm_reconfigure_card<'a>(
    pending: &'a PendingReconfigure,
    home: Option<&Path>,
) -> Column<'a, Message> {
    let header = text(crate::t!("updates-confirm-reconfigure"))
        .size(14)
        .font(BOLD);
    let blurb = text(crate::t!("updates-reconfigure-blurb"))
        .size(12)
        .color(MUTED);

    let cfg_label = text(crate::t!("updates-config")).size(12).color(MUTED);
    let cfg_value = text(pending.config_path.display().to_string())
        .size(12)
        .font(styles::MONO);

    let mut col: Column<'a, Message> = column![header, blurb, cfg_label, cfg_value].spacing(6);

    let lp_label = if pending.load_paths.is_empty() {
        text(crate::t!("updates-load-paths-none"))
            .size(12)
            .color(MUTED)
    } else {
        text(crate::t!(
            "updates-load-paths",
            count = pending.load_paths.len()
        ))
        .size(12)
        .color(MUTED)
    };
    col = col.push(lp_label);
    for p in &pending.load_paths {
        col = col.push(text(p.display().to_string()).size(12).font(styles::MONO));
    }
    if let Some(notes) = load_path_notes(&pending.load_paths, home) {
        col = col.push(notes);
    }

    let confirm = button(text(crate::t!("updates-confirm-reconfigure-btn")).size(13))
        .padding([8, 16])
        .style(styles::btn_primary)
        .on_press(Message::ReconfigureConfirmed);
    let cancel = button(text(crate::t!("common-cancel")).size(13))
        .padding([8, 16])
        .style(styles::btn_ghost)
        .on_press(Message::ReconfigureCancelled);
    col = col.push(row![confirm, cancel].spacing(8));

    col
}

fn section_card<'a>(
    header_label: impl Into<String>,
    body: Element<'a, Message>,
) -> Element<'a, Message> {
    let header = text(header_label.into()).size(16).font(BOLD);
    let inner = column![header, body].spacing(10);
    container(inner)
        .padding(20)
        .width(Length::Fill)
        .style(styles::card)
        .into()
}

fn primary_button<'a>(
    label: impl Into<String>,
    tip: &'a str,
    msg: Message,
    busy: bool,
    is_primary: bool,
) -> Element<'a, Message> {
    let style: fn(&iced::Theme, iced::widget::button::Status) -> iced::widget::button::Style =
        if is_primary {
            styles::btn_primary
        } else {
            styles::btn_secondary
        };
    let btn = button(text(label.into()).size(13))
        .padding([8, 16])
        .style(style)
        .on_press_maybe(if busy { None } else { Some(msg) });
    tooltip(
        btn,
        container(text(tip).size(12))
            .padding(6)
            .style(styles::card_flat),
        tooltip::Position::Top,
    )
    .into()
}

fn user_summary(app: &App) -> Element<'_, Message> {
    if app.updates.loading_channels {
        return text(crate::t!("updates-loading-channels"))
            .size(12)
            .color(MUTED)
            .into();
    }
    if let Some(e) = &app.updates.error {
        return text(crate::t!("updates-error-channels", error = e.clone()))
            .size(12)
            .color(styles::DANGER)
            .into();
    }

    let last = match app.updates.mtimes.user_pull {
        Some(t) => crate::t!("updates-last-pulled", age = humanize_age(t)),
        None => crate::t!("updates-last-pulled-never"),
    };

    let channels = if app.updates.channels.is_empty() {
        crate::t!("updates-channels-none")
    } else {
        let mut parts: Vec<String> = Vec::with_capacity(app.updates.channels.len());
        for c in &app.updates.channels {
            let h = c
                .commit
                .as_deref()
                .map(|c| short_hash(c).to_string())
                .unwrap_or_else(|| crate::t!("updates-channel-no-commit"));
            parts.push(format!("{} {}", c.name, h));
        }
        crate::t!("updates-channels", list = parts.join(", "))
    };

    let mut col: Column<'_, Message> = Column::new().spacing(2);
    col = col.push(text(last).size(12).color(MUTED));
    col = col.push(text(channels).size(12).color(MUTED));
    col.into()
}

fn system_summary(app: &App) -> Element<'_, Message> {
    let root = match app.updates.mtimes.root_pull {
        Some(t) => crate::t!("updates-last-pulled-root", age = humanize_age(t)),
        None => crate::t!("updates-last-pulled-root-never"),
    };
    let reconf = match app.updates.mtimes.system_profile {
        Some(t) => crate::t!("updates-last-reconfigured", age = humanize_age(t)),
        None => crate::t!("updates-last-reconfigured-never"),
    };

    let mut col: Column<'_, Message> = Column::new().spacing(2);
    col = col.push(text(root).size(12).color(MUTED));
    col = col.push(text(reconf).size(12).color(MUTED));
    col.into()
}
