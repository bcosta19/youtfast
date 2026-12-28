use super::*;
use std::path::PathBuf;

use youtfast_appearance::theme::Palette;
use youtfast_core::download::DownloadSpeedLimit;

/// A fresh file under the build tree (never /tmp).
fn path(name: &str) -> PathBuf {
    let dir = std::env::var("CARGO_TARGET_TMPDIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../target").to_owned());
    std::fs::create_dir_all(&dir).unwrap();
    Path::new(&dir).join(format!(
        "youtfast-{name}-{}.json",
        youtfast_core::util::now()
    ))
}

#[test]
fn the_alerts_settings_clamp_and_default() {
    assert_eq!(clamp_alerts_every(0), 5);
    assert_eq!(clamp_alerts_every(7), 5);
    assert_eq!(clamp_alerts_every(10), 15);
    assert_eq!(clamp_alerts_every(45), 60);
    assert_eq!(clamp_alerts_every(300), 60);
    let settings = Settings::default();
    assert!(settings.alerts);
    assert!(settings.desktop_notifications);
    assert_eq!(settings.alerts_every_minutes, 15);
    // An older file (none of the new keys) loads them too.
    let parsed: Settings = serde_json::from_str(r#"{"volume": 40.0, "theme": "dark"}"#).unwrap();
    assert_eq!(parsed.alerts_every_minutes, 15);
    assert!(parsed.alerts);
    assert!(parsed.desktop_notifications);
    assert!(!parsed.scroll_miniplayer);
    assert!(!parsed.start_on_first_button);
    assert_eq!(parsed.volume, 40.0);
}

#[test]
fn history_sync_defaults_for_old_files_and_round_trips_every_choice() {
    let old: Settings = serde_json::from_str(r#"{"volume": 40.0}"#).unwrap();
    assert_eq!(old.history_sync, HistorySync::Separate);
    assert_eq!(old.playback_buffer, PlaybackBuffer::Standard);
    for history_sync in [
        HistorySync::Separate,
        HistorySync::Merged,
        HistorySync::SendToYoutube,
    ] {
        let settings = Settings {
            history_sync,
            ..Settings::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), settings);
    }
    assert_eq!(PlaybackBuffer::Standard.limits(), ("150MiB", "50MiB"));
    assert_eq!(PlaybackBuffer::Standard.cache_window(), (60, 30));
    assert_eq!(PlaybackBuffer::Compact.limits(), ("50MiB", "20MiB"));
    assert_eq!(PlaybackBuffer::Compact.cache_window(), (30, 15));
    for playback_buffer in [PlaybackBuffer::Standard, PlaybackBuffer::Compact] {
        let settings = Settings {
            playback_buffer,
            ..Settings::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), settings);
    }
    assert!(old.update_notifications);
    assert!(!old.auto_update);
    assert!(old.last_notified_version.is_none());
    assert!(old.last_updated_version.is_none());
    assert!(old.last_updated_changelog.is_none());
}

#[test]
fn round_trip() {
    let path = path("settings");
    let settings = Settings {
        language: youtfast_i18n::Locale::PortugueseBrazil,
        quality: Quality::Max(720),
        volume: 40.0,
        scroll_miniplayer: true,
        start_on_first_button: true,
        ..Settings::default()
    };
    settings.save(&path).unwrap();
    assert_eq!(Settings::load(&path).unwrap(), settings);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn a_missing_file_is_the_defaults() {
    assert_eq!(
        Settings::load(&path("missing")).unwrap(),
        Settings::default()
    );
}

#[test]
fn an_empty_file_is_the_defaults() {
    let settings: Settings = serde_json::from_str("{}").unwrap();
    assert_eq!(settings, Settings::default());
}

#[test]
fn a_partial_file_keeps_what_it_has() {
    let settings: Settings = serde_json::from_str(r#"{"quality":{"Max":720}}"#).unwrap();
    assert_eq!(settings.quality, Quality::Max(720));
    assert_eq!(settings.volume, 100.0);
}

#[test]
fn an_unreadable_file_is_moved_aside() {
    let path = path("bad-settings");
    std::fs::write(&path, "not json").unwrap();
    assert_eq!(Settings::load(&path).unwrap(), Settings::default());
    assert!(!path.exists());
    let aside = format!("{}.unreadable-*", path.display());
    let prefix = format!(
        "{}.unreadable-",
        path.file_name().unwrap().to_string_lossy()
    );
    let found = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .unwrap_or_else(|| panic!("{aside} should exist"));
    std::fs::remove_file(found.path()).unwrap();
}

#[test]
fn the_interface_font_defaults_to_the_systems_and_is_kept() {
    use youtfast_appearance::theme::InterfaceFont;
    assert_eq!(Settings::default().interface_font, InterfaceFont::System);
    let settings: Settings = serde_json::from_str(r#"{"interface_font":"inter"}"#).unwrap();
    assert_eq!(settings.interface_font, InterfaceFont::Inter);
    let json = serde_json::to_string(&settings).unwrap();
    assert!(json.contains(r#""interface_font":"inter""#));
    let again: Settings = serde_json::from_str(&json).unwrap();
    assert_eq!(again.interface_font, InterfaceFont::Inter);
}

#[test]
fn the_saved_interface_font_reads_older_and_unknown_values() {
    use youtfast_appearance::theme::InterfaceFont;
    let read = |json: &str| serde_json::from_str::<InterfaceFont>(json).unwrap();
    assert_eq!(read(r#""system""#), InterfaceFont::System);
    assert_eq!(read(r#""inter""#), InterfaceFont::Inter);
    assert_eq!(
        read(r#"{"family":"Adwaita Sans"}"#),
        InterfaceFont::Family("Adwaita Sans".into())
    );
    // What this version does not know is the system's face, not an
    // error that would set the whole settings file aside.
    for unknown in [
        r#""serif""#,
        r#"{"family":" "}"#,
        r#"{"file":"/x"}"#,
        "7",
        "null",
    ] {
        assert_eq!(read(unknown), InterfaceFont::System, "{unknown}");
    }
    let family = InterfaceFont::Family("Fira Sans".into());
    let json = serde_json::to_string(&family).unwrap();
    assert_eq!(json, r#"{"family":"Fira Sans"}"#);
    assert_eq!(read(&json), family);
    assert_eq!(
        serde_json::to_string(&InterfaceFont::Inter).unwrap(),
        r#""inter""#
    );
    // Inside a settings file, an unknown font leaves the rest readable.
    let settings: Settings =
        serde_json::from_str(r#"{"interface_font":{"file":"/x"},"volume":40}"#).unwrap();
    assert_eq!(settings.interface_font, InterfaceFont::System);
    assert!((settings.volume - 40.0).abs() < f64::EPSILON);
}

#[test]
fn an_older_file_loads_as_auto() {
    let settings: Settings =
        serde_json::from_str(r#"{"quality":{"Max":720},"volume":40}"#).unwrap();
    assert_eq!(settings.theme, ThemeChoice::Auto);
    assert_eq!(settings.language, youtfast_i18n::Locale::English);
    assert_eq!(
        settings.interface_font,
        youtfast_appearance::theme::InterfaceFont::System
    );
    assert!(settings.custom_theme_cache.is_none());
    assert!(settings.system_theme_cache.is_none());
}

#[test]
fn the_palette_follows_the_theme_choice() {
    use youtfast_appearance::theme::InterfaceStyle;

    let default_dark = Palette::for_style(InterfaceStyle::default(), true);
    let default_light = Palette::for_style(InterfaceStyle::default(), false);
    let with_theme = |theme| Settings {
        theme,
        ..Settings::default()
    };
    assert_eq!(with_theme(ThemeChoice::Auto).palette(), default_dark);
    assert_eq!(with_theme(ThemeChoice::Light).palette(), default_light);
    assert_eq!(with_theme(ThemeChoice::Dark).palette(), default_dark);
    // Built-in dark/light palettes follow the chosen interface style.
    for style in InterfaceStyle::ALL {
        let dark = Settings {
            interface_style: style,
            theme: ThemeChoice::Dark,
            ..Settings::default()
        };
        let light = Settings {
            interface_style: style,
            theme: ThemeChoice::Light,
            ..Settings::default()
        };
        assert_eq!(dark.palette(), Palette::for_style(style, true));
        assert_eq!(light.palette(), Palette::for_style(style, false));
    }
    // Automatic picks the desktop's cached palette when there is one.
    let mut omarchy = Palette::light();
    omarchy.accent = egui::Color32::from_rgb(1, 2, 3);
    let mut settings = Settings {
        system_theme_cache: Some(CustomTheme {
            filename: "omarchy.json".into(),
            palette: omarchy,
        }),
        ..Settings::default()
    };
    assert_eq!(settings.palette(), omarchy);
    // A custom palette comes from its cache, matching the filename.
    let mut nord = Palette::dark();
    nord.accent = egui::Color32::from_rgb(4, 5, 6);
    settings.custom_theme_cache = Some(CustomTheme {
        filename: "Nord.json".into(),
        palette: nord,
    });
    settings.theme = ThemeChoice::Custom("Nord.json".into());
    assert_eq!(settings.palette(), nord);
    // A cache for another file does not count.
    settings.theme = ThemeChoice::Custom("Gone.json".into());
    assert_eq!(settings.palette(), default_dark);
}

#[test]
fn interface_style_round_trips_and_falls_back_on_unknown() {
    use youtfast_appearance::theme::InterfaceStyle;

    for style in InterfaceStyle::ALL {
        let settings = Settings {
            interface_style: style,
            ..Settings::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        let decoded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.interface_style, style);
    }
    let unknown: Settings = serde_json::from_str(r#"{"interface_style":"future_style"}"#).unwrap();
    assert_eq!(unknown.interface_style, InterfaceStyle::default());

    // Material Tonal gently tints custom/Omarchy surfaces toward the accent.
    let mut custom = Palette::dark();
    custom.accent = egui::Color32::from_rgb(0xd0, 0xbc, 0xff);
    let tinted = Settings {
        interface_style: InterfaceStyle::MaterialTonal,
        theme: ThemeChoice::Custom("Nord.json".into()),
        custom_theme_cache: Some(CustomTheme {
            filename: "Nord.json".into(),
            palette: custom,
        }),
        ..Settings::default()
    }
    .palette();
    assert_ne!(tinted.surface, custom.surface);
    assert_eq!(tinted.accent, custom.accent);
}

#[test]
fn a_damaged_theme_cache_keeps_the_other_settings() {
    let text = r#"{
        "theme": {"custom": "gruvbox.json"},
        "volume": 37,
        "custom_theme_cache": {"palette": "broken"},
        "system_theme_cache": {"filename": "omarchy.json"}
    }"#;
    let settings: Settings = serde_json::from_str(text).unwrap();
    assert_eq!(settings.theme, ThemeChoice::Custom("gruvbox.json".into()));
    assert_eq!(settings.volume, 37.0);
    assert!(settings.custom_theme_cache.is_none());
    assert!(settings.system_theme_cache.is_none());
    // An intact cache survives, and round-trips.
    let settings = Settings {
        theme: ThemeChoice::Custom("Nord.json".into()),
        custom_theme_cache: Some(CustomTheme {
            filename: "Nord.json".into(),
            palette: Palette::dark(),
        }),
        ..Settings::default()
    };
    let json = serde_json::to_string(&settings).unwrap();
    assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), settings);
}

fn entry(button: SidebarButton, visible: bool) -> SidebarEntry {
    SidebarEntry { button, visible }
}

#[test]
fn the_default_sidebar_lists_every_button_shown_in_the_original_order() {
    let buttons: Vec<_> = default_sidebar().iter().map(|e| e.button).collect();
    assert_eq!(buttons, SidebarButton::ALL);
    assert!(default_sidebar().iter().all(|e| e.visible));
    // A file from before the setting loads the default.
    let parsed: Settings = serde_json::from_str(r#"{"volume": 40.0}"#).unwrap();
    assert_eq!(parsed.sidebar, default_sidebar());
}

#[test]
fn non_array_sidebar_does_not_discard_other_settings() {
    let parsed: Settings = serde_json::from_value(serde_json::json!({
        "sidebar": null,
        "hide_watched": true,
    }))
    .unwrap();
    assert!(parsed.hide_watched);
    assert_eq!(sanitize_sidebar(parsed.sidebar), default_sidebar());
}

#[test]
fn non_array_channel_speeds_do_not_discard_other_settings() {
    let parsed: Settings = serde_json::from_value(serde_json::json!({
        "channel_speeds": {"UC_one": 1.5},
        "hide_watched": true,
    }))
    .unwrap();
    assert!(parsed.hide_watched);
    assert!(parsed.channel_speeds.is_empty());
}

#[test]
fn a_damaged_sidebar_list_is_completed_without_losing_the_other_settings() {
    let text = r#"{
        "volume": 37,
        "sidebar": [
            {"button": "history", "visible": false},
            {"button": "from_the_future"},
            {"button": "home"},
            {"button": "history", "visible": true},
            "nonsense",
            {"button": "settings", "visible": false}
        ]
    }"#;
    let settings: Settings = serde_json::from_str(text).unwrap();
    assert_eq!(settings.volume, 37.0);
    let got: Vec<_> = settings
        .sidebar
        .iter()
        .map(|e| (e.button, e.visible))
        .collect();
    use SidebarButton as B;
    assert_eq!(
        got,
        [
            (B::History, false),
            (B::Home, true),
            (B::Settings, true),
            (B::Subscriptions, true),
            (B::WatchLater, true),
            (B::Downloads, true),
            (B::Liked, true),
            (B::Playlists, true),
            (B::Notifications, true),
            (B::Account, true),
        ]
    );
    let json = serde_json::to_string(&settings).unwrap();
    assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), settings);
}

#[test]
fn account_and_settings_cannot_be_hidden() {
    let hidden = SidebarButton::ALL.map(|button| entry(button, false));
    for e in sanitize_sidebar(hidden.to_vec()) {
        assert_eq!(e.visible, !e.button.can_hide(), "{:?}", e.button);
    }
    assert!(!SidebarButton::Account.can_hide());
    assert!(!SidebarButton::Settings.can_hide());
    assert!(SidebarButton::Home.can_hide());
}

#[test]
fn playback_speed_defaults_for_old_files_and_round_trips() {
    let old: Settings = serde_json::from_str(r#"{"volume": 40.0}"#).unwrap();
    assert_eq!(old.playback_speed, 1.0);
    assert!(old.channel_speeds.is_empty());

    let mut settings = Settings {
        playback_speed: 1.5,
        ..Settings::default()
    };
    settings.set_channel_speed("UC_one".into(), 1.75);
    settings.set_channel_speed("UC_two".into(), 0.75);
    let path = path("speed-roundtrip");
    settings.save(&path).unwrap();
    assert_eq!(Settings::load(&path).unwrap(), settings);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn channel_speeds_stay_bounded_dropping_oldest_and_sanitize_damaged_entries() {
    let mut settings = Settings::default();
    for i in 0..(MAX_CHANNEL_SPEEDS + 5) {
        settings.set_channel_speed(format!("UC_{i}"), 1.25);
    }
    assert_eq!(settings.channel_speeds.len(), MAX_CHANNEL_SPEEDS);
    // Oldest 5 (0..5) were dropped; refreshing an existing one moves it to newest.
    for i in 0..5 {
        assert_eq!(settings.channel_speed(&format!("UC_{i}")), None);
    }
    assert_eq!(settings.channel_speed("UC_5"), Some(1.25));
    settings.set_channel_speed("UC_5".into(), 1.5);
    settings.set_channel_speed("UC_extra".into(), 2.0);
    assert_eq!(settings.channel_speeds.len(), MAX_CHANNEL_SPEEDS);
    assert_eq!(settings.channel_speed("UC_5"), Some(1.5));
    assert_eq!(settings.channel_speed("UC_6"), None);
    assert!(settings.remove_channel_speed("UC_5"));
    assert!(!settings.remove_channel_speed("UC_5"));
    assert_eq!(settings.channel_speed("UC_5"), None);

    let damaged = r#"{
        "playback_speed": 99.0,
        "channel_speeds": [
            {"channel_id": "", "speed": 1.5},
            {"channel_id": "UC_a", "speed": 0.1},
            {"channel_id": "UC_a", "speed": 1.5},
            "invalid",
            {"channel_id": "UC_b", "speed": 5.0}
        ]
    }"#;
    let parsed: Settings = serde_json::from_str(damaged).unwrap();
    assert_eq!(parsed.playback_speed, 2.0);
    assert_eq!(parsed.channel_speed("UC_a"), Some(1.5));
    assert_eq!(parsed.channel_speed("UC_b"), Some(2.0));
    assert_eq!(parsed.channel_speeds.len(), 2);
}

#[test]
fn sponsorblock_categories_default_to_original_behavior_and_survive_damaged_entries() {
    use youtfast_core::model::{SponsorBehavior, SponsorCategory};

    // Old settings.json with only `"sponsorblock": true` matches legacy behavior.
    let old_path = path("sb-old");
    std::fs::write(&old_path, r#"{"sponsorblock": true}"#).unwrap();
    let old = Settings::load(&old_path).unwrap();
    assert!(old.sponsorblock);
    assert_eq!(
        old.sponsorblock_categories.get(SponsorCategory::Sponsor),
        SponsorBehavior::AutoSkip
    );
    assert_eq!(
        old.sponsorblock_categories.get(SponsorCategory::Selfpromo),
        SponsorBehavior::AutoSkip
    );
    assert_eq!(
        old.sponsorblock_categories
            .get(SponsorCategory::Interaction),
        SponsorBehavior::AutoSkip
    );
    for cat in [
        SponsorCategory::Intro,
        SponsorCategory::Outro,
        SponsorCategory::Preview,
        SponsorCategory::MusicOfftopic,
        SponsorCategory::Filler,
    ] {
        assert_eq!(
            old.sponsorblock_categories.get(cat),
            SponsorBehavior::ManualSkip
        );
    }
    std::fs::remove_file(&old_path).unwrap();

    // Invalid/unknown values inside sponsorblock_categories fall back per category
    // without moving the file aside.
    let damaged_path = path("sb-damaged");
    std::fs::write(
        &damaged_path,
        r#"{
            "volume": 55.0,
            "sponsorblock": true,
            "sponsorblock_categories": {
                "sponsor": "ignore",
                "intro": "auto_skip",
                "outro": "seek_bar_only",
                "selfpromo": "not_a_behavior",
                "preview": 42,
                "future_category": "auto_skip"
            }
        }"#,
    )
    .unwrap();
    let loaded = Settings::load(&damaged_path).unwrap();
    assert!(damaged_path.exists());
    assert_eq!(loaded.volume, 55.0);
    assert!(loaded.sponsorblock);
    assert_eq!(
        loaded.sponsorblock_categories.get(SponsorCategory::Sponsor),
        SponsorBehavior::Ignore
    );
    assert_eq!(
        loaded.sponsorblock_categories.get(SponsorCategory::Intro),
        SponsorBehavior::AutoSkip
    );
    assert_eq!(
        loaded.sponsorblock_categories.get(SponsorCategory::Outro),
        SponsorBehavior::SeekBarOnly
    );
    assert_eq!(
        loaded
            .sponsorblock_categories
            .get(SponsorCategory::Selfpromo),
        SponsorBehavior::AutoSkip
    );
    assert_eq!(
        loaded.sponsorblock_categories.get(SponsorCategory::Preview),
        SponsorBehavior::ManualSkip
    );
    std::fs::remove_file(&damaged_path).unwrap();

    // Non-object sponsorblock_categories also falls back cleanly.
    let non_object: Settings =
        serde_json::from_str(r#"{"sponsorblock_categories": "invalid"}"#).unwrap();
    assert_eq!(
        non_object.sponsorblock_categories,
        SponsorCategories::default()
    );

    // Customized categories round-trip through save/load.
    let rt_path = path("sb-roundtrip");
    let mut settings = Settings {
        sponsorblock: true,
        ..Settings::default()
    };
    settings
        .sponsorblock_categories
        .set(SponsorCategory::Intro, SponsorBehavior::AutoSkip);
    settings
        .sponsorblock_categories
        .set(SponsorCategory::Filler, SponsorBehavior::SeekBarOnly);
    settings
        .sponsorblock_categories
        .set(SponsorCategory::Sponsor, SponsorBehavior::Ignore);
    settings.save(&rt_path).unwrap();
    assert_eq!(Settings::load(&rt_path).unwrap(), settings);
    std::fs::remove_file(&rt_path).unwrap();
}

#[test]
fn hide_watched_defaults_false_for_old_files_and_round_trips() {
    let old: Settings = serde_json::from_str(r#"{"volume": 40.0}"#).unwrap();
    assert!(!old.hide_watched);

    let settings = Settings {
        hide_watched: true,
        ..Settings::default()
    };
    let path = path("hide-watched-roundtrip");
    settings.save(&path).unwrap();
    let loaded = Settings::load(&path).unwrap();
    assert!(loaded.hide_watched);
    assert_eq!(loaded, settings);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn dearrow_settings_default_to_false_and_round_trip() {
    let defaults = Settings::default();
    assert!(!defaults.dearrow_titles);
    assert!(!defaults.dearrow_thumbnails);

    let legacy: Settings = serde_json::from_str(r#"{"volume": 65.0}"#).unwrap();
    assert!(!legacy.dearrow_titles);
    assert!(!legacy.dearrow_thumbnails);

    let enabled = Settings {
        dearrow_titles: true,
        dearrow_thumbnails: true,
        ..Settings::default()
    };
    let json = serde_json::to_string(&enabled).unwrap();
    assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), enabled);
}

#[test]
fn device_sync_defaults_for_old_files_and_sanitizes_fields() {
    let old: Settings = serde_json::from_str(r#"{"volume": 40.0}"#).unwrap();
    assert_eq!(old.device_sync, DeviceSync::default());
    assert!(!old.device_sync.enabled);
    assert_eq!(old.device_sync.port, crate::sync::DEFAULT_SYNC_PORT);
    assert_eq!(old.device_sync.every_minutes, 15);

    let sanitized = DeviceSync {
        enabled: true,
        port: 80,
        peer_address: format!("  {}  ", "a".repeat(300)),
        pairing_key: format!("  {}  ", "b".repeat(200)),
        every_minutes: 42,
    }
    .sanitized();
    assert_eq!(sanitized.port, crate::sync::DEFAULT_SYNC_PORT);
    assert_eq!(
        sanitized.peer_address.chars().count(),
        crate::sync::MAX_PEER_ADDRESS_CHARS
    );
    assert_eq!(
        sanitized.pairing_key.chars().count(),
        crate::sync::MAX_PAIRING_KEY_CHARS
    );
    assert_eq!(sanitized.every_minutes, 30);

    let settings = Settings {
        device_sync: DeviceSync {
            enabled: true,
            port: 40000,
            peer_address: "100.64.0.2:40000".into(),
            pairing_key: crate::sync::generate_pairing_key(),
            every_minutes: 5,
        },
        ..Settings::default()
    };
    let json = serde_json::to_string(&settings).unwrap();
    assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), settings);
}

#[test]
fn download_settings_phase2_fields_default_and_round_trip() {
    let old: DownloadSettings = serde_json::from_str(
        r#"{"enabled":true,"notice_accepted":true,"parallel":2,"notify":true}"#,
    )
    .unwrap();
    assert!(!old.save_subtitles);
    assert_eq!(old.speed_limit, DownloadSpeedLimit::Off);

    let unknown: DownloadSpeedLimit = serde_json::from_str("\"99\"").unwrap();
    assert_eq!(unknown, DownloadSpeedLimit::Off);

    for choice in DownloadSpeedLimit::CHOICES {
        let json = serde_json::to_string(&choice).unwrap();
        let decoded: DownloadSpeedLimit = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, choice);
    }
}

#[test]
fn download_settings_are_opt_in_and_keep_defaults_for_older_files() {
    let old: Settings = serde_json::from_str(r#"{"volume":42}"#).unwrap();
    assert_eq!(old.volume, 42.0);
    assert_eq!(old.downloads, DownloadSettings::default());
    let mut partial: Settings =
        serde_json::from_str(r#"{"downloads":{"enabled":true,"parallel":200}}"#).unwrap();
    partial.downloads.sanitize();
    assert!(!partial.downloads.enabled);
    assert_eq!(partial.downloads.parallel, 3);
    assert!(partial.downloads.notify);
}

#[test]
fn linked_tvs_persist_deduplicate_sanitize_and_forget() {
    let legacy: Settings = serde_json::from_str(r#"{"volume":50}"#).unwrap();
    assert!(legacy.linked_tvs.is_empty());

    let mut settings = Settings::default();
    assert!(!settings.remember_linked_tv("   ".into(), "TV".into()));
    assert!(!settings.remember_linked_tv("bad\nid".into(), "TV".into()));
    assert!(settings.remember_linked_tv("screen-1".into(), "  Living\nroom  ".into()));
    assert_eq!(
        settings.linked_tvs,
        vec![LinkedTv {
            screen: "screen-1".into(),
            name: "Livingroom".into(),
        }]
    );
    // Re-pairing the same screen updates its name without duplicating.
    assert!(settings.remember_linked_tv("screen-1".into(), "Den TV".into()));
    assert!(!settings.remember_linked_tv("screen-1".into(), "Den TV".into()));
    assert_eq!(settings.linked_tvs.len(), 1);
    assert_eq!(settings.linked_tvs[0].name, "Den TV");

    let json = serde_json::to_string(&settings).unwrap();
    let decoded: Settings = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.linked_tvs, settings.linked_tvs);

    assert!(settings.forget_linked_tv("screen-1"));
    assert!(!settings.forget_linked_tv("screen-1"));
    assert!(settings.linked_tvs.is_empty());
    // Empty list is omitted from serialized JSON.
    assert!(
        !serde_json::to_string(&settings)
            .unwrap()
            .contains("linked_tvs")
    );

    // Deserialization drops invalid entries and caps at MAX_LINKED_TVS.
    let mut many: Vec<LinkedTv> = (0..40)
        .map(|i| LinkedTv {
            screen: format!("screen-{i}"),
            name: format!("TV {i}"),
        })
        .collect();
    many.push(LinkedTv {
        screen: String::new(),
        name: "Invalid".into(),
    });
    let bounded = sanitize_linked_tvs(many);
    assert_eq!(bounded.len(), MAX_LINKED_TVS);
    assert_eq!(bounded.last().unwrap().screen, "screen-39");

    // Malformed entries and oversized arrays in settings.json never discard other settings.
    let mut raw_entries: Vec<serde_json::Value> = (0..40)
        .map(|i| serde_json::json!({"screen": format!("s-{i}"), "name": format!("TV {i}")}))
        .collect();
    raw_entries.insert(2, serde_json::json!("not an object"));
    raw_entries.insert(5, serde_json::json!({"screen": 42, "name": "bad"}));
    raw_entries.insert(7, serde_json::json!({"screen": "   ", "name": "blank"}));
    raw_entries.push(serde_json::json!({"screen": "s-39", "name": "Updated TV 39"}));
    let damaged: Settings = serde_json::from_value(serde_json::json!({
        "volume": 33.0,
        "linked_tvs": raw_entries,
    }))
    .unwrap();
    assert_eq!(damaged.volume, 33.0);
    assert_eq!(damaged.linked_tvs.len(), MAX_LINKED_TVS);
    assert_eq!(
        damaged.linked_tvs.last().unwrap(),
        &LinkedTv {
            screen: "s-39".into(),
            name: "Updated TV 39".into(),
        }
    );

    let non_array: Settings =
        serde_json::from_str(r#"{"volume": 44.0, "linked_tvs": {"bad": true}}"#).unwrap();
    assert_eq!(non_array.volume, 44.0);
    assert!(non_array.linked_tvs.is_empty());
}
