//! The History group's device sync card: pairing, peers, network and status.

use egui::{RichText, Ui};
use youtfast_i18n::{format as trf, gettext as tr};

use super::{INTERVAL_PICKER_WIDTH, button_row_width, interval_picker};
use crate::settings::{CONTROL_WIDTH, setting_row, switch_row};
use crate::widgets;
use youtfast_app::{Action, State, SyncStatus};
use youtfast_appearance::icons::Icon;
use youtfast_appearance::theme;
use youtfast_core::util;
use youtfast_storage::sync::{
    ERR_PAIRING_KEY_INVALID, MAX_PAIRING_KEY_CHARS, MAX_PEER_ADDRESS_CHARS, MIN_SYNC_PORT,
    SyncNetwork, normalize_pairing_key,
};

fn sync_network_icon(network: SyncNetwork) -> Icon {
    match network {
        SyncNetwork::Tailscale => Icon::Tailscale,
        SyncNetwork::NetBird => Icon::NetBird,
        SyncNetwork::WireGuard => Icon::WireGuard,
        SyncNetwork::ZeroTier => Icon::ZeroTier,
        SyncNetwork::Vpn => Icon::Vpn,
        SyncNetwork::LocalNetwork => Icon::Lan,
    }
}

pub(super) fn device_sync_card(ui: &mut Ui, state: &State, actions: &mut Vec<Action>) {
    let locale = state.settings.language;
    let palette = &state.palette;
    widgets::card(ui, palette, |ui| {
        let sync = &state.settings.device_sync;
        let enabled = sync.enabled;
        if switch_row(
            ui,
            palette,
            &tr(locale, "Device sync"),
            &tr(
                locale,
                "Sync your device subscriptions, watch history with resume positions, Watch later, device playlists, hidden videos, and blocked channels directly between your computers over Tailscale, NetBird, or your local network. Accounts and sessions are never shared.",
            ),
            enabled,
            &tr(locale, "Device sync"),
        ) {
            actions.push(Action::SetDeviceSyncEnabled(!enabled));
        }
        if !enabled {
            return;
        }

        let card = widgets::on_card(palette);
        widgets::hairline_divider(ui, palette);
        ui.vertical(|ui| {
            ui.label(
                RichText::new(tr(locale, "This device").as_ref())
                    .font(theme::medium(14.5))
                    .color(palette.text),
            );
            if state.sync_addresses.is_empty() {
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            tr(
                                locale,
                                "No active Tailscale, NetBird, or local network address found.",
                            )
                            .as_ref(),
                        )
                        .font(theme::regular(13.0))
                        .color(palette.secondary),
                    )
                    .wrap(),
                );
            } else {
                ui.add_space(6.0);
                let copy_address = tr(locale, "Copy address");
                ui.spacing_mut().item_spacing.y = 2.0;
                for addr in &state.sync_addresses {
                    let endpoint = addr.endpoint(sync.port);
                    let network_label = tr(locale, addr.network.label());
                    let copy_hint = format!("{copy_address} ({network_label})");
                    let icon = sync_network_icon(addr.network);
                    let icon_tint = if addr.network == SyncNetwork::LocalNetwork {
                        palette.secondary
                    } else {
                        palette.text
                    };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.add(icon.image(icon_tint, 15.0))
                            .on_hover_text(network_label.as_ref());
                        let ip_response = ui
                            .add(
                                egui::Label::new(
                                    RichText::new(&endpoint)
                                        .font(egui::FontId::monospace(13.0))
                                        .color(palette.text),
                                )
                                .sense(egui::Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(network_label.as_ref());
                        let copy_clicked =
                            widgets::icon_button(ui, Icon::Copy, 14.0, &copy_hint).clicked();
                        if ip_response.clicked() || copy_clicked {
                            actions.push(Action::CopySyncAddress(endpoint));
                        }
                    });
                }
            }
        });

        widgets::hairline_divider(ui, palette);
        let new_key = tr(locale, "New key");
        let copy_key = tr(locale, "Copy key");
        let mut pairing_key = sync.pairing_key.clone();
        let valid_key = normalize_pairing_key(&pairing_key).is_some();
        let key_width =
            (button_row_width(ui, &[copy_key.as_ref(), new_key.as_ref()]) + 8.0 + 180.0)
                .max(CONTROL_WIDTH);
        setting_row(
            ui,
            palette,
            &tr(locale, "Pairing key"),
            &tr(
                locale,
                "Generate a key on one device and copy it to the other.",
            ),
            key_width,
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if widgets::button(ui, &card, new_key.as_ref(), widgets::ButtonStyle::Normal)
                    .clicked()
                {
                    actions.push(Action::GenerateDeviceSyncKey);
                }
                ui.add_enabled_ui(valid_key, |ui| {
                    if widgets::button(ui, &card, copy_key.as_ref(), widgets::ButtonStyle::Normal)
                        .clicked()
                    {
                        actions.push(Action::CopySyncKey);
                    }
                });
                let response = widgets::text_input(
                    ui,
                    palette,
                    &mut pairing_key,
                    widgets::TextInputConfig {
                        id: egui::Id::unique("device-sync-pairing-key"),
                        width: 180.0,
                        hint: "",
                        password: true,
                        monospace: true,
                        char_limit: Some(MAX_PAIRING_KEY_CHARS),
                    },
                );
                if response.changed() {
                    actions.push(Action::SetDeviceSyncKey(pairing_key));
                }
            },
        );

        widgets::hairline_divider(ui, palette);
        let mut peer = sync.peer_address.clone();
        setting_row(
            ui,
            palette,
            &tr(locale, "Other device address"),
            &tr(
                locale,
                "Leave empty to find your other computers automatically on the local network, Tailscale, or NetBird, or enter an address (for example, 100.64.0.2:38452).",
            ),
            CONTROL_WIDTH,
            |ui| {
                let response = widgets::text_input(
                    ui,
                    palette,
                    &mut peer,
                    widgets::TextInputConfig {
                        id: egui::Id::unique("device-sync-peer"),
                        width: 220.0,
                        hint: "100.64.0.2:38452",
                        password: false,
                        monospace: true,
                        char_limit: Some(MAX_PEER_ADDRESS_CHARS),
                    },
                );
                if response.changed() {
                    actions.push(Action::SetDeviceSyncPeer(peer));
                }
            },
        );

        widgets::hairline_divider(ui, palette);
        let port_id = egui::Id::unique("device-sync-port");
        let (mut port_text, mut port_synced) = ui.data_mut(|data| {
            data.get_temp::<(String, String)>(port_id)
                .unwrap_or_else(|| (state.sync_port_draft.clone(), state.sync_port_draft.clone()))
        });
        if port_synced != state.sync_port_draft {
            port_text = state.sync_port_draft.clone();
            port_synced = state.sync_port_draft.clone();
        }
        setting_row(
            ui,
            palette,
            &tr(locale, "Listen port"),
            &tr(
                locale,
                "TCP port on this computer for incoming device sync requests (1024–65535).",
            ),
            CONTROL_WIDTH,
            |ui| {
                let response = widgets::text_input(
                    ui,
                    palette,
                    &mut port_text,
                    widgets::TextInputConfig {
                        id: port_id,
                        width: 88.0,
                        hint: "38452",
                        password: false,
                        monospace: true,
                        char_limit: Some(5),
                    },
                );
                let enter_pressed =
                    response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if response.lost_focus() || enter_pressed {
                    if let Ok(port) = port_text.trim().parse::<u16>()
                        && port >= MIN_SYNC_PORT
                    {
                        port_text = port.to_string();
                        actions.push(Action::SetDeviceSyncPort(port));
                    } else {
                        port_text = state.sync_port_draft.clone();
                    }
                }
            },
        );
        ui.data_mut(|data| data.insert_temp(port_id, (port_text, port_synced)));

        widgets::hairline_divider(ui, palette);
        setting_row(
            ui,
            palette,
            &tr(locale, "Sync every"),
            &tr(locale, "Time between automatic sync checks."),
            INTERVAL_PICKER_WIDTH,
            |ui| {
                if let Some(minutes) = interval_picker(
                    ui,
                    palette,
                    locale,
                    "device-sync-interval",
                    sync.every_minutes,
                ) {
                    actions.push(Action::SetDeviceSyncEvery(minutes));
                }
            },
        );

        widgets::hairline_divider(ui, palette);
        let (status_text, status_tint) = match &state.sync_status {
            SyncStatus::Idle if !valid_key => (
                youtfast_i18n::message(locale, ERR_PAIRING_KEY_INVALID).into_owned(),
                palette.warning,
            ),
            SyncStatus::Idle => (tr(locale, "Ready to sync.").into_owned(), palette.secondary),
            SyncStatus::Syncing => (tr(locale, "Syncing…").into_owned(), palette.blue),
            SyncStatus::Synced(at) => (
                trf(
                    locale,
                    "Last synced {ago}",
                    &[("ago", &util::ago(*at, util::now(), locale))],
                ),
                palette.green,
            ),
            SyncStatus::Failed(err) => (
                youtfast_i18n::message(locale, err).into_owned(),
                palette.danger,
            ),
        };
        let sync_now = tr(locale, "Sync now");
        let syncing = matches!(state.sync_status, SyncStatus::Syncing);
        let status_width = button_row_width(ui, &[sync_now.as_ref()]).max(CONTROL_WIDTH);
        crate::settings::row(
            ui,
            status_width,
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(locale, "Sync status"))
                            .font(theme::medium(14.0))
                            .color(palette.text),
                    );
                    if widgets::style_spec(ui).hairline_dividers {
                        widgets::status_pill(ui, &status_text, status_tint);
                    }
                });
                if !widgets::style_spec(ui).hairline_dividers {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&status_text)
                                .font(theme::regular(13.0))
                                .color(palette.secondary),
                        )
                        .wrap(),
                    );
                }
            },
            |ui| {
                ui.add_enabled_ui(!syncing, |ui| {
                    if widgets::button(
                        ui,
                        &card,
                        sync_now.as_ref(),
                        if widgets::style_spec(ui).hairline_dividers {
                            widgets::ButtonStyle::Primary
                        } else {
                            widgets::ButtonStyle::Normal
                        },
                    )
                    .clicked()
                    {
                        actions.push(Action::SyncDevicesNow);
                    }
                });
            },
        );
    });
}
