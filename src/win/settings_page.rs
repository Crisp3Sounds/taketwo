use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsTab {
    Recording,
    Audio,
    Streaming,
}

pub(super) fn countdown_label(seconds: u32) -> String {
    if seconds == 0 {
        "Off".into()
    } else {
        format!("{seconds} seconds")
    }
}

enum Control {
    Switch(bool),
    Menu(String),
    Button(String),
}

struct Row(&'static str, Control, Act);

impl SettingsTab {
    fn rows(self, s: &Settings, microphones: &[(String, String)]) -> Vec<Row> {
        use Act::Preference;
        use Control::*;
        use PaletteAction as P;
        match self {
            Self::Recording => vec![
                Row(
                    "File format",
                    Menu(Format::get(&s.format).name.to_string()),
                    Act::PopupFormat,
                ),
                Row(
                    "Quality",
                    Menu(["Small", "Balanced", "High"][s.quality.min(2)].into()),
                    Act::PopupQuality,
                ),
                Row("Frame rate", Menu(format!("{} fps", s.fps)), Act::PopupFps),
                Row(
                    "Start countdown",
                    Menu(countdown_label(s.countdown)),
                    Act::CountdownMenu,
                ),
                Row(
                    "Show cursor",
                    Switch(s.cursor),
                    Act::ToggleBool(BoolSetting::Cursor),
                ),
                Row(
                    "Live preview",
                    Switch(s.live_preview),
                    Act::ToggleBool(BoolSetting::LivePreview),
                ),
                Row(
                    "Copy finished recording",
                    Switch(s.copy_when_done),
                    Act::ToggleBool(BoolSetting::CopyWhenDone),
                ),
                Row("Save folder", Button(s.folder.clone()), Act::ChangeFolder),
            ],
            Self::Audio => {
                let mic = match &s.microphone_id {
                    None => "System default",
                    Some(id) => microphones
                        .iter()
                        .find(|(key, _)| key == id)
                        .map(|(_, name)| name.as_str())
                        .unwrap_or("Device unavailable"),
                };
                vec![
                    Row(
                        "PC sound",
                        Switch(s.system_sound),
                        Act::ToggleBool(BoolSetting::SystemSound),
                    ),
                    Row(
                        "PC volume",
                        Button(format!("{:.0}%", s.system_gain * 100.0)),
                        Preference(P::CycleSystemGain),
                    ),
                    Row(
                        "PC sync offset",
                        Button(format!("{} ms", s.system_offset_ms)),
                        Preference(P::CycleSystemOffset),
                    ),
                    Row(
                        "Microphone",
                        Switch(s.microphone),
                        Act::ToggleBool(BoolSetting::Microphone),
                    ),
                    Row("Input device", Menu(mic.into()), Act::MicrophoneDevice),
                    Row(
                        "Microphone volume",
                        Button(format!("{:.0}%", s.mic_gain * 100.0)),
                        Preference(P::CycleMicGain),
                    ),
                    Row(
                        "Microphone sync offset",
                        Button(format!("{} ms", s.mic_offset_ms)),
                        Preference(P::CycleMicOffset),
                    ),
                    Row(
                        "Microphone cleanup",
                        Switch(s.mic_dsp),
                        Act::ToggleBool(BoolSetting::MicDsp),
                    ),
                ]
            }
            Self::Streaming => {
                let resolution = if s.stream_width == 0 {
                    "Source".into()
                } else {
                    format!("{} × {}", s.stream_width, s.stream_height)
                };
                let mut rows = vec![Row(
                    "Service",
                    Button(presets::service_label(&s.stream_service).into()),
                    Preference(P::CycleStreamService),
                )];
                if matches!(s.stream_service.as_str(), "custom" | "rumble") {
                    rows.push(Row(
                        "Server URL",
                        Button(
                            if s.stream_url.is_empty() {
                                "Set URL"
                            } else {
                                "Change URL"
                            }
                            .into(),
                        ),
                        Act::Prompt("!url "),
                    ));
                }
                rows.extend([
                    Row(
                        "Stream key",
                        Button(
                            if s.stream_key_enc.is_empty() {
                                "Add key"
                            } else {
                                "Replace key"
                            }
                            .into(),
                        ),
                        Act::Prompt("!key "),
                    ),
                    Row(
                        "Video bitrate",
                        Button(format!("{} kbps", s.stream_bitrate)),
                        Preference(P::CycleStreamBitrate),
                    ),
                    Row(
                        "Resolution",
                        Button(resolution),
                        Preference(P::CycleStreamResolution),
                    ),
                    Row(
                        "Save a local MKV copy",
                        Switch(s.stream_copy_local),
                        Preference(P::ToggleStreamLocal),
                    ),
                ]);
                rows
            }
        }
    }
}

impl SettingsTab {
    pub(super) fn draw(
        self,
        d: &mut Draw<'_>,
        settings: &Settings,
        microphones: &[(String, String)],
        notice: Option<&Notice>,
    ) {
        let tab = self;
        d.ui.text("Settings", 24., 39., 23., Weight::Bold, TEXT, Align::Left);
        d.button(
            370.,
            22.,
            106.,
            34.,
            "Done",
            BtnStyle::Active,
            Act::Settings(None),
            true,
        );
        for (index, (page, label)) in [
            (SettingsTab::Recording, "Recording"),
            (SettingsTab::Audio, "Audio"),
            (SettingsTab::Streaming, "Streaming"),
        ]
        .into_iter()
        .enumerate()
        {
            d.toggle(
                24. + index as f32 * 154.,
                78.,
                144.,
                36.,
                label,
                tab == page,
                Act::Settings(Some(page)),
                true,
            );
        }
        let rows = tab.rows(settings, microphones);
        d.card(24., 132., 452., rows.len() as f32 * 60.);
        for (i, Row(label, control, action)) in rows.into_iter().enumerate() {
            let y = 162. + i as f32 * 60.;
            if i > 0 {
                d.ui.line(42., y - 30., 458., y - 30., BORDER, 1.);
            }
            d.ui.text(label, 42., y, 13., Weight::SemiBold, TEXT, Align::Left);
            match control {
                Control::Switch(on) => {
                    d.ui.text(
                        if on { "On" } else { "Off" },
                        401.,
                        y,
                        12.,
                        Weight::SemiBold,
                        if on { TEXT } else { MUTED },
                        Align::Right,
                    );
                    d.ui.rect(
                        412.,
                        y - 12.,
                        46.,
                        24.,
                        12.,
                        if on { SELECT } else { (72, 79, 103, 255) },
                    );
                    d.ui.circle(if on { 446. } else { 424. }, y, 9., (255, 255, 255, 255));
                    d.add_hit(36., y - 26., 428., 52., action, true);
                }
                Control::Menu(value) => {
                    let text = d.ui.fit(&value, 12.5, Weight::SemiBold, 150.);
                    d.menu_button(
                        266.,
                        y - 17.,
                        192.,
                        34.,
                        &text,
                        BtnStyle::Secondary,
                        action,
                        true,
                    );
                }
                Control::Button(value) => {
                    let text = d.ui.fit(&value, 12.5, Weight::SemiBold, 168.);
                    d.button(
                        266.,
                        y - 17.,
                        192.,
                        34.,
                        &text,
                        BtnStyle::Secondary,
                        action,
                        true,
                    );
                }
            }
        }
        let hint = match tab {
            SettingsTab::Recording => "Select the folder path to change where captures are saved.",
            SettingsTab::Audio => "Click a volume or sync value to cycle through the options.",
            SettingsTab::Streaming => {
                "Click values to cycle. Paste a key with Ctrl+V, then press Enter."
            }
        };
        d.ui.text(hint, 250., 638., 12., Weight::Regular, MUTED, Align::Center);
        let (status, color) = match notice {
            Some(n) => (n.text.as_str(), if n.error { ACCENT } else { TEXT }),
            None => ("Changes save automatically. Press Esc to return.", MUTED),
        };
        let text = d.ui.fit(status, 12., Weight::SemiBold, 452.);
        d.ui.text(
            &text,
            250.,
            672.,
            12.,
            Weight::SemiBold,
            color,
            Align::Center,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_render_with_distinct_click_targets() {
        let settings = Settings::default();
        for tab in [
            SettingsTab::Recording,
            SettingsTab::Audio,
            SettingsTab::Streaming,
        ] {
            let mut pix = Pixmap::new(MAIN_W as u32, MAIN_H as u32).unwrap();
            let mut d = Draw {
                ui: Ui::new(&mut pix, 1.),
                hits: vec![],
            };
            d.ui.clear(BG);
            tab.draw(&mut d, &settings, &[], None);
            assert_eq!(d.hits.len(), 4 + tab.rows(&settings, &[]).len());
            for (i, hit) in d.hits.iter().enumerate() {
                assert!(
                    hit.x >= 0.
                        && hit.y >= 0.
                        && hit.x + hit.w <= MAIN_W
                        && hit.y + hit.h <= MAIN_H
                );
                for other in &d.hits[..i] {
                    assert!(
                        hit.x + hit.w <= other.x
                            || other.x + other.w <= hit.x
                            || hit.y + hit.h <= other.y
                            || other.y + other.h <= hit.y
                    );
                }
            }
            if let Some(dir) = std::env::var_os("TAKETWO_PREVIEW_DIR") {
                pix.save_png(PathBuf::from(dir).join(format!("settings-{}.png", tab as u8)))
                    .unwrap();
            }
        }
    }

    #[test]
    fn streaming_controls_do_not_display_credentials() {
        let mut settings = Settings::default();
        settings.stream_service = "custom".into();
        settings.stream_url = "rtmps://example.test/private".into();
        settings.stream_key_enc = "private".into();
        let rows = SettingsTab::Streaming.rows(&settings, &[]);
        assert!(rows.iter().any(|row| matches!(row.2, Act::Prompt("!url "))));
        assert!(rows.iter().any(|row| matches!(row.2, Act::Prompt("!key "))));
        for Row(_, value, _) in rows {
            if let Control::Button(label) = value {
                assert!(!label.contains("private"));
            }
        }
        settings.stream_service = "twitch".into();
        assert!(
            !SettingsTab::Streaming
                .rows(&settings, &[])
                .iter()
                .any(|row| matches!(row.2, Act::Prompt("!url ")))
        );
    }
}
