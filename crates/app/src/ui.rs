// SPDX-License-Identifier: AGPL-3.0-only
//! All screens (plan section 11). Pure functions of [`App`] state.

use automode::{Category, Fallback};
use eq::{BandType, DynamicDirection, PresetKind};
use iced::widget::canvas::{self, Frame, Path, Stroke};
use iced::widget::{
    Column, button, checkbox, column, container, pick_list, progress_bar, radio, row, rule,
    scrollable, slider, space, text, text_input, toggler, tooltip,
};
use iced::{
    Alignment, Background, Border, Color, Element, Length, Point, Rectangle, Renderer, Theme, mouse,
};
use layout_detect::{Channel, Layout};
use presets::mix::{MAIN_PROFILE, MonitorChoice, ProfileChoice};
use presets::{HrtfSetting, WindowsMode};
use renderers::{LatencyMode, LayoutParams, OutputMode};

use crate::fields::{self, GlobalField, Spec};
use crate::platform::{Os, SPEAKER_LAYOUTS};
use crate::{
    APP_NAME, App, AppIssue, DynField, FilePurpose, Message, NoticeKind, Screen, SpeakerPick,
    SpeakerView,
};

const SIDEBAR_WIDTH: f32 = 190.0;
const LABEL_WIDTH: f32 = 190.0;
const VALUE_WIDTH: f32 = 80.0;

// ---------------------------------------------------------------- choices

macro_rules! choice {
    ($name:ident, $inner:ty, |$v:ident| $label:expr) => {
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name(pub $inner);
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                let $v = &self.0;
                write!(f, "{}", $label)
            }
        }
    };
}

choice!(ModeChoice, OutputMode, |m| match m {
    OutputMode::Headphones => "Headphones (binaural)",
    OutputMode::StereoSpeakers => "Stereo speakers",
    OutputMode::SurroundSpeakers => "Real surround speakers",
});
choice!(LatencyChoice, LatencyMode, |l| match l {
    LatencyMode::LowLatency => "Low latency (≈ 10 ms)",
    LatencyMode::Quality => "Quality (≈ 25 ms)",
});
choice!(HrtfChoice, HrtfSetting, |h| match h {
    HrtfSetting::Small => "Built-in: small head".to_owned(),
    HrtfSetting::Medium => "Built-in: medium head".to_owned(),
    HrtfSetting::Large => "Built-in: large head".to_owned(),
    HrtfSetting::Sofa(p) => format!(
        "SOFA: {}",
        p.file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    ),
});
choice!(LayoutChoice, Layout, |l| l.name());
choice!(WinModeChoice, WindowsMode, |m| match m {
    WindowsMode::Standard => "Standard — third-party virtual cable",
    WindowsMode::Direct => "Direct — on the output device (APO)",
    WindowsMode::AdvancedDriver => "Advanced — Open Surround driver (test signing)",
    WindowsMode::AdvancedScream => "Advanced — Scream driver (test signing)",
});
choice!(BandTypeChoice, BandType, |b| b.label());
choice!(DirectionChoice, DynamicDirection, |d| match d {
    DynamicDirection::BoostBelow => "Boost when quiet",
    DynamicDirection::CutAbove => "Cut when loud",
});
choice!(FallbackChoice, Fallback, |f| match f {
    Fallback::Music => "Music preset",
    Fallback::Game => "Game preset",
    Fallback::Movie => "Movie preset",
    Fallback::Off => "Dynamic EQ off",
});
choice!(PresetChoice, Option<PresetKind>, |p| p
    .map_or("Off", |k| k.label()));
choice!(SlotChoice, (Option<usize>, String), |s| s.1.clone());
// A profile pick: the choice and its label.
choice!(ProfilePick, (ProfileChoice, String), |p| p.1.clone());
choice!(MonitorPick, (MonitorChoice, String), |p| p.1.clone());
choice!(NamePick, String, |n| n.clone());
choice!(SizePick, (f32, f32), |s| format!("{:.0} × {:.0}", s.0, s.1));
choice!(DiagonalPick, f32, |d| format!("{d}\""));

// ---------------------------------------------------------------- shell

mod info;

pub fn view(app: &App) -> Element<'_, Message> {
    // An app's info view takes over the whole window.
    if let Some(id) = &app.info {
        return info::view(app, id);
    }
    let nav = Screen::ALL.iter().fold(
        column![text(APP_NAME).size(22), space().height(12)].spacing(4),
        |col, &screen| {
            let style = if screen == app.screen {
                button::primary
            } else {
                button::text
            };
            col.push(
                button(text(screen.label()))
                    .width(Length::Fill)
                    .style(style)
                    .on_press(Message::Navigate(screen)),
            )
        },
    );
    let power = toggler(app.settings.enabled)
        .label(if app.settings.enabled {
            "Processing on"
        } else {
            "Bypassed"
        })
        .on_toggle(Message::SetEnabled);
    // A waiting update: one click to the Updates section.
    let update_hint: Element<'_, Message> = if app.update.state == crate::UpdateState::Available {
        button(text("Update available").size(13))
            .width(Length::Fill)
            .style(button::success)
            .on_press(Message::Navigate(Screen::Settings))
            .into()
    } else {
        space().height(0).into()
    };
    let sidebar = container(
        column![nav, space().height(Length::Fill), update_hint, power]
            .spacing(8)
            .width(SIDEBAR_WIDTH)
            .height(Length::Fill),
    )
    .padding(16)
    .height(Length::Fill);

    let mut main = column![].spacing(14).padding(24).width(Length::Fill);
    for b in banners(app) {
        main = main.push(b);
    }
    main = main.push(match app.screen {
        Screen::Home => home(app),
        Screen::Surround => surround(app),
        Screen::Eq => eq_screen(app),
        Screen::Dynamic => dynamic(app),
        Screen::Mixer => mixer(app),
        Screen::Screens => screens(app),
        Screen::Profiles => profiles(app),
        Screen::AutoMode => auto_mode(app),
        Screen::Device => device(app),
        Screen::Settings => settings(app),
    });

    row![
        sidebar,
        rule::vertical(1),
        scrollable(main).height(Length::Fill)
    ]
    .height(Length::Fill)
    .into()
}

fn banners(app: &App) -> Vec<Element<'_, Message>> {
    let mut out = Vec::new();
    if let Some(p) = &app.import_preview {
        out.push(banner(
            Color::from_rgb8(0x1f, 0x4e, 0x8c),
            row![
                column![text("Import preset?").size(16), text(p.summary()).size(13)]
                    .spacing(4)
                    .width(Length::Fill),
                button(text("Import"))
                    .style(button::secondary)
                    .on_press(Message::ImportConfirm),
                button(text("Cancel"))
                    .style(button::text)
                    .on_press(Message::ImportCancel),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        ));
    }
    // Per-app mixing: problems are shown for the app that has them.
    for (r, issue) in crate::app_issues(app) {
        if app.dismissed_issues.contains(&(r.id.clone(), issue)) {
            continue;
        }
        out.push(app_banner(app, r, issue));
    }
    if app.per_app {
        // (The whole-output notices below are for one-stream modes.)
    } else if app.status.mono && app.settings.global.process_mono {
        out.push(banner(
            AMBER,
            row![
                column![
                    text("Mono audio: playing with full surround anyway").size(16),
                    text(MONO_PROCESSED_DETAIL).size(13),
                ]
                .spacing(4)
                .width(Length::Fill),
                button(text("Pass mono through untouched"))
                    .style(button::secondary)
                    .on_press(Message::ProcessMono(false)),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        ));
    } else if app.status.mono {
        out.push(banner(
            Color::from_rgb8(0x8b, 0x1e, 0x1e),
            row![
                column![
                    text("Mono audio isn't supported.").size(16),
                    text(
                        "Play stereo or multichannel content. Audio is passing through unprocessed."
                    )
                    .size(13),
                ]
                .spacing(4)
                .width(Length::Fill),
                button(text("Use full surround for mono"))
                    .style(button::secondary)
                    .on_press(Message::ProcessMono(true)),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        ));
    } else if app.status.nonstandard && !app.nonstandard_dismissed {
        let layout = app.status.layout.map_or("—", Layout::name);
        out.push(banner(
            Color::from_rgb8(0x7a, 0x5a, 0x10),
            row![
                column![
                    text("Unsupported channel layout detected").size(16),
                    text(format!("Playing as {layout}. Quality may be reduced.")).size(13),
                ]
                .spacing(4)
                .width(Length::Fill),
                button(text("Stop until format changes"))
                    .style(button::secondary)
                    .on_press(Message::StopUntilFormatChanges),
                button(text("Dismiss"))
                    .style(button::text)
                    .on_press(Message::DismissNonstandard),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        ));
    }
    if app.restart_pending {
        let busy = app.restarting;
        out.push(banner(
            Color::from_rgb8(0x1f, 0x4e, 0x8c),
            row![
                column![
                    text("Restart the sound server to stop system upmixing").size(16),
                    text("Audio will cut out for a second. You can also do this later or log out and back in.")
                        .size(13),
                ]
                .spacing(4)
                .width(Length::Fill),
                button(text(if busy { "Restarting…" } else { "Restart now" }))
                    .style(button::secondary)
                    .on_press_maybe((!busy).then_some(Message::RestartSoundServer)),
                button(text("Later"))
                    .style(button::text)
                    .on_press(Message::DismissRestart),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        ));
    }
    if app.status.stopped && !app.per_app {
        out.push(banner(
            Color::from_rgb8(0x45, 0x45, 0x50),
            text("Stopped until the audio format changes.")
                .size(14)
                .into(),
        ));
    }
    if let Some(n) = &app.notice {
        let color = match n.kind {
            NoticeKind::Info => Color::from_rgb8(0x2a, 0x4a, 0x3a),
            NoticeKind::Error => Color::from_rgb8(0x7a, 0x22, 0x22),
        };
        out.push(banner(
            color,
            row![
                text(n.text.as_str()).size(14).width(Length::Fill),
                button(text("Dismiss"))
                    .style(button::text)
                    .on_press(Message::DismissNotice),
            ]
            .align_y(Alignment::Center)
            .into(),
        ));
    }
    out
}

const RED: Color = Color::from_rgb8(0x8b, 0x1e, 0x1e);
const AMBER: Color = Color::from_rgb8(0x7a, 0x5a, 0x10);
const GREY: Color = Color::from_rgb8(0x45, 0x45, 0x50);

/// Headline and detail of an app's notice.
pub fn issue_text(app: &App, r: &crate::mixer::MixerRow, issue: AppIssue) -> (String, String) {
    let name = r.name.as_str();
    let layout = match r.layout {
        Some(Layout::Stereo) => "stereo",
        Some(l) => l.name(),
        None => "multichannel audio",
    };
    match issue {
        AppIssue::CaptureFailed => (
            format!("{name}: its sound can't be picked up"),
            r.error.clone().unwrap_or_default(),
        ),
        AppIssue::Mono => (
            format!("{name} is playing mono audio, which isn't supported"),
            "Its sound passes through unprocessed. Turn on pass-through for it in the Mixer to hide this."
                .into(),
        ),
        AppIssue::PassthroughImprovable => (
            format!("{name} could sound better"),
            format!(
                "It's on pass-through but is playing {layout}. Turn pass-through off to give it surround{}.",
                if app.settings.app_mix(&r.id).profile == presets::mix::ProfileChoice::Auto {
                    ""
                } else {
                    " with its profile"
                }
            ),
        ),
        AppIssue::MonoProcessed => (
            format!("{name} is playing mono with full surround"),
            MONO_PROCESSED_DETAIL.to_owned(),
        ),
        AppIssue::Nonstandard => (
            format!("{name}: unsupported channel layout"),
            format!("Playing as {layout}. Quality may be reduced."),
        ),
        AppIssue::Stopped => (
            format!("{name} is stopped until its audio format changes"),
            String::new(),
        ),
    }
}

const MONO_PROCESSED_DETAIL: &str = "Mono has no direction information, so surround can only place it in front of you and may sound less natural. You asked for this in Surround → Global.";

fn issue_color(issue: AppIssue) -> Color {
    match issue {
        AppIssue::CaptureFailed | AppIssue::Mono => RED,
        AppIssue::PassthroughImprovable | AppIssue::Nonstandard | AppIssue::MonoProcessed => AMBER,
        AppIssue::Stopped => GREY,
    }
}

fn app_banner<'a>(
    app: &'a App,
    r: &'a crate::mixer::MixerRow,
    issue: AppIssue,
) -> Element<'a, Message> {
    let (head, detail) = issue_text(app, r, issue);
    let mut words = column![text(head).size(16)].spacing(4).width(Length::Fill);
    if !detail.is_empty() {
        words = words.push(text(detail).size(13));
    }
    let id = r.id.clone();
    let mut row = row![words].spacing(12).align_y(Alignment::Center);
    match issue {
        AppIssue::PassthroughImprovable => {
            row = row.push(
                button(text("Turn off pass-through"))
                    .style(button::secondary)
                    .on_press(Message::MixPassthrough(id.clone(), false)),
            );
        }
        AppIssue::Nonstandard => {
            row = row.push(
                button(text("Stop this app until its format changes"))
                    .style(button::secondary)
                    .on_press(Message::StopAppUntilFormatChanges(id.clone())),
            );
        }
        AppIssue::Mono => {
            row = row.push(
                button(text("Use full surround for mono"))
                    .style(button::secondary)
                    .on_press(Message::ProcessMono(true)),
            );
            row = row.push(
                button(text("Use pass-through"))
                    .style(button::secondary)
                    .on_press(Message::MixPassthrough(id.clone(), true)),
            );
        }
        AppIssue::MonoProcessed => {
            row = row.push(
                button(text("Pass mono through untouched"))
                    .style(button::secondary)
                    .on_press(Message::ProcessMono(false)),
            );
        }
        AppIssue::CaptureFailed | AppIssue::Stopped => {}
    }
    if issue != AppIssue::Stopped {
        row = row.push(
            button(text("Dismiss"))
                .style(button::text)
                .on_press(Message::DismissAppIssue(id, issue)),
        );
    }
    banner(issue_color(issue), row.into())
}

fn banner<'a>(color: Color, content: Element<'a, Message>) -> Element<'a, Message> {
    container(content)
        .padding(14)
        .width(Length::Fill)
        .style(move |_t: &Theme| container::Style {
            background: Some(Background::Color(color)),
            text_color: Some(Color::WHITE),
            border: Border {
                radius: 8.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

fn title(t: &str) -> Element<'_, Message> {
    text(t).size(28).into()
}

fn section<'a>(heading: &'a str, body: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(column![text(heading).size(17), body.into()].spacing(10))
        .padding(16)
        .width(Length::Fill)
        .style(container::rounded_box)
        .into()
}

fn card<'a>(heading: &'a str, value: String, detail: String) -> Element<'a, Message> {
    container(
        column![
            text(heading).size(13),
            text(value).size(20),
            text(detail).size(12)
        ]
        .spacing(6),
    )
    .padding(16)
    .width(Length::Fill)
    .height(112)
    .style(container::rounded_box)
    .into()
}

/// Hovering a slider shows what it does and how each direction changes
/// the sound.
fn explained<'a>(
    el: impl Into<Element<'a, Message>>,
    label: &str,
    help: &str,
) -> Element<'a, Message> {
    let Some((lower, higher)) = fields::directions(label) else {
        return el.into();
    };
    let mut tip = column![].spacing(6).max_width(380);
    if !help.is_empty() {
        tip = tip.push(text(help.to_owned()).size(13));
    }
    tip = tip
        .push(text(format!("◀  Left / lower: {lower}")).size(13))
        .push(text(format!("▶  Right / higher: {higher}")).size(13));
    tooltip(
        el,
        container(tip).padding(10).style(container::rounded_box),
        tooltip::Position::Top,
    )
    .gap(6)
    .into()
}

fn slider_row<'a>(
    spec: Spec,
    value: f32,
    on_change: impl Fn(f32) -> Message + 'a,
) -> Element<'a, Message> {
    let row = row![
        text(spec.label).width(LABEL_WIDTH),
        slider(
            spec.min..=spec.max,
            value.clamp(spec.min, spec.max),
            on_change
        )
        .step(spec.step)
        .width(Length::Fill),
        text(spec.format(value)).width(VALUE_WIDTH),
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    explained(row, spec.label, spec.help)
}

/// A slider row with a ↺ button that puts it back to `default`.
fn slider_row_reset<'a>(
    spec: Spec,
    value: f32,
    default: f32,
    on_change: impl Fn(f32) -> Message + 'a,
) -> Element<'a, Message> {
    let changed = (value - default).abs() > spec.step * 0.5;
    let reset = on_change(default);
    let button = tooltip(
        button(text("↺").size(14))
            .style(button::text)
            .padding([0, 6])
            .on_press_maybe(changed.then_some(reset)),
        container(text(format!("Back to the default ({})", spec.format(default))).size(13))
            .padding(6)
            .style(container::rounded_box),
        tooltip::Position::Left,
    );
    row![slider_row(spec, value, on_change), button]
        .spacing(4)
        .align_y(Alignment::Center)
        .into()
}

fn db(level: f32) -> f32 {
    20.0 * level.max(1e-6).log10()
}

/// Meter bar position: −60 dBFS … 0 dBFS → 0 … 1.
fn meter(level: f32) -> f32 {
    ((db(level) + 60.0) / 60.0).clamp(0.0, 1.0)
}

// ---------------------------------------------------------------- home

fn home(app: &App) -> Element<'_, Message> {
    let s = &app.status;
    let (device, device_detail) = if s.running {
        (
            "Running".to_owned(),
            app.outputs
                .iter()
                .find(|o| o.id == app.settings.output_device)
                .map_or_else(|| "System default output".to_owned(), |o| o.label.clone()),
        )
    } else if let Some(e) = &s.error {
        ("Error".to_owned(), e.clone())
    } else {
        ("Not running".to_owned(), String::new())
    };
    let layout = s
        .layout
        .map_or_else(|| "No audio".to_owned(), |l| l.name().to_owned());
    let layout_detail = if s.mono {
        "Mono — passed through".to_owned()
    } else if s.nonstandard {
        "Unusual channel pattern".to_owned()
    } else {
        String::new()
    };
    let (output, output_detail) = match app.settings.global.output_mode {
        OutputMode::Headphones => ("Headphones", "Binaural"),
        OutputMode::StereoSpeakers => ("Stereo speakers", "Crosstalk cancellation"),
        OutputMode::SurroundSpeakers => ("Surround speakers", app.settings.speaker_layout.as_str()),
    };
    let preset = app.active_preset.map_or("Off", |k| k.label()).to_owned();
    let auto_detail = match (&app.decision, app.settings.auto.enabled) {
        (Some(d), true) => d.app.clone().unwrap_or_default(),
        (None, true) => "Waiting for an app".to_owned(),
        (_, false) => "Manual".to_owned(),
    };

    let mut inputs = column![text("Input channels").size(15)].spacing(4);
    for ch in Channel::ALL {
        let active = s.active.contains(ch);
        inputs = inputs.push(
            row![
                text(ch.short_name()).width(40).size(13),
                progress_bar(0.0..=1.0, meter(s.in_peak[ch as usize])).girth(8),
                text(if active { "●" } else { "" }).width(16).size(12),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }
    let mut outputs = column![text("Output").size(15)].spacing(4);
    for (i, level) in s.out_peak.iter().enumerate() {
        outputs = outputs.push(
            row![
                text(format!("{}", i + 1)).width(40).size(13),
                progress_bar(0.0..=1.0, meter(*level)).girth(8)
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }
    let stats = text(format!(
        "{} · {} Hz · latency {:.1} ms · limiter {:.1} dB · dropouts {}",
        s.backend, s.sample_rate, s.latency_ms, s.limiter_db, s.xruns
    ))
    .size(13);

    column![
        title("Home"),
        row![
            card("Audio", device, device_detail),
            card("Detected layout", layout, layout_detail),
            card("Output", output.to_owned(), output_detail.to_owned()),
            card("Dynamic preset", preset, auto_detail),
        ]
        .spacing(14),
        row![
            container(inputs)
                .padding(16)
                .width(Length::FillPortion(3))
                .style(container::rounded_box),
            container(outputs)
                .padding(16)
                .width(Length::FillPortion(2))
                .style(container::rounded_box),
        ]
        .spacing(14),
        stats,
    ]
    .spacing(18)
    .into()
}

// ---------------------------------------------------------------- surround

fn surround(app: &App) -> Element<'_, Message> {
    let g = app.edit_global();
    let editing_profile = app.editing_profile().is_some();
    let mut globals = column![].spacing(10);
    for f in GlobalField::for_mode(g.output_mode) {
        let f = *f;
        // Bass management belongs to the one real output, not to profiles.
        if editing_profile && f == GlobalField::BassCrossover {
            continue;
        }
        globals = globals.push(slider_row_reset(
            f.spec(),
            f.get(&g),
            f.get(&renderers::GlobalParams::default()),
            move |v| Message::Global(f, v),
        ));
    }
    globals = globals.push(
        column![
            toggler(app.settings.global.process_mono)
                .label("Give mono audio the full surround treatment")
                .on_toggle(Message::ProcessMono),
            text(
                "Off: mono plays untouched (it has no direction to work from). \
                 On: it plays centred through surround, room, EQ and dynamic EQ, \
                 with a notice while mono plays. Applies to all apps."
            )
            .size(12),
        ]
        .spacing(4),
    );
    globals = globals.push(
        row![
            button(text("Reset the global sliders"))
                .style(button::secondary)
                .on_press(Message::ResetGlobal),
        ]
        .spacing(10),
    );

    let mut targets = vec![NamePick(MAIN_PROFILE.to_owned())];
    targets.extend(
        app.settings
            .profiles
            .iter()
            .map(|p| NamePick(p.name.clone())),
    );
    let current = NamePick(
        app.editing_profile()
            .map_or_else(|| MAIN_PROFILE.to_owned(), |p| p.name.clone()),
    );
    let editing = row![
        text("Editing").width(LABEL_WIDTH),
        pick_list(targets, Some(current), |n| Message::EditTarget(
            (n.0 != MAIN_PROFILE).then_some(n.0)
        )),
        text(if editing_profile {
            "Apps using this profile hear these sliders. Output mode and speakers stay on the Device screen."
        } else {
            "The main settings: used by apps on \"Main settings\" and when no profile applies."
        })
        .size(13),
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    let layout = app.surround_layout();
    let params = app.edit_layout_params(layout);
    let layouts: Vec<LayoutChoice> = Layout::ALL.iter().map(|l| LayoutChoice(*l)).collect();
    let header = row![
        text("Layout").width(LABEL_WIDTH),
        pick_list(layouts, Some(LayoutChoice(layout)), |c| {
            Message::SurroundTab(c.0)
        }),
        checkbox(app.follow_detected)
            .label("Follow detected layout")
            .on_toggle(Message::FollowDetected),
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    let mut per_layout = column![header].spacing(10);
    let defaults = LayoutParams::default_for(layout);
    for f in LayoutParams::fields_for(layout) {
        let f = *f;
        per_layout = per_layout.push(slider_row_reset(
            fields::layout_spec(f),
            fields::layout_get(&params, f),
            fields::layout_get(&defaults, f),
            move |v| Message::LayoutValue(f, v),
        ));
    }
    per_layout = per_layout.push(
        row![
            button(text("Reset this layout"))
                .style(button::secondary)
                .on_press(Message::ResetLayout),
            button(text("Reset all layouts"))
                .style(button::secondary)
                .on_press(Message::ResetAllLayouts),
            button(text("Export sliders…"))
                .style(button::secondary)
                .on_press(Message::PickFile(FilePurpose::ExportSurround)),
        ]
        .spacing(10),
    );

    column![
        title("Surround"),
        editing,
        section("Global", globals),
        section("Speaker placement", speaker_placement(app, layout)),
        section("Layout sliders", per_layout),
    ]
    .spacing(18)
    .into()
}

/// Plain name of a channel ("Front left").
fn channel_label(ch: layout_detect::Channel) -> &'static str {
    use layout_detect::Channel as C;
    match ch {
        C::FrontLeft => "Front left",
        C::FrontRight => "Front right",
        C::FrontCenter => "Centre",
        C::Lfe => "Subwoofer",
        C::BackLeft => "Back left",
        C::BackRight => "Back right",
        C::SideLeft => "Side left",
        C::SideRight => "Side right",
        C::TopFrontLeft => "Top front left",
        C::TopFrontRight => "Top front right",
        C::TopBackLeft => "Top back left",
        C::TopBackRight => "Top back right",
    }
}

/// Speakers on the placement canvas, with where they are now.
fn placement_items(app: &App, layout: Layout) -> Vec<SpeakerItem> {
    use renderers::speakers::{SLOT_CHANNELS, used_slots};
    match app.speaker_view {
        SpeakerView::Sound => {
            let params = app.edit_layout_params(layout);
            used_slots(layout, &params)
                .iter()
                .enumerate()
                .filter(|(_, u)| **u)
                .map(|(slot, _)| {
                    let pick = SpeakerPick::Sound(slot);
                    SpeakerItem {
                        pick,
                        label: SLOT_CHANNELS[slot].short_name(),
                        spot: app.speaker_spot(pick),
                        moved: params.spots[slot].is_some(),
                    }
                })
                .collect()
        }
        SpeakerView::Real => {
            let set = presets::build::speaker_set(&app.settings.speaker_layout);
            layout_detect::Channel::ALL
                .iter()
                .enumerate()
                .filter(|(_, c)| set.contains(**c))
                .map(|(ch, c)| {
                    let pick = SpeakerPick::Real(ch);
                    SpeakerItem {
                        pick,
                        label: if *c == layout_detect::Channel::Lfe {
                            "Sub"
                        } else {
                            c.short_name()
                        },
                        spot: app.speaker_spot(pick),
                        moved: app.settings.global.speaker_spots[ch].is_some(),
                    }
                })
                .collect()
        }
    }
}

/// The "Speaker placement" section: a top-down canvas to drag speakers
/// around, and the selected speaker's height and distance.
fn speaker_placement(app: &App, layout: Layout) -> Element<'_, Message> {
    let mode = app.settings.global.output_mode;
    let real_mode = mode == OutputMode::SurroundSpeakers;
    let view = if real_mode {
        app.speaker_view
    } else {
        SpeakerView::Sound
    };
    let mut col = column![].spacing(10);
    if real_mode {
        col = col.push(
            row![
                radio(
                    "Where sound comes from",
                    SpeakerView::Sound,
                    Some(view),
                    Message::SpeakerView
                ),
                radio(
                    "Where your speakers are",
                    SpeakerView::Real,
                    Some(view),
                    Message::SpeakerView
                ),
            ]
            .spacing(20),
        );
    }
    col = col.push(
        text(match (view, real_mode) {
            (SpeakerView::Real, _) => {
                "Drag each speaker to where it really stands in your room. Sound is \
                 panned so every channel still comes from its proper direction, and \
                 nearer speakers are delayed and turned down so all of them arrive \
                 together. (Your speakers, not part of profiles.)"
            }
            (SpeakerView::Sound, true) => {
                "Drag a channel to move where it sounds from: it's panned between your \
                 speakers to come from there. Nearer is louder."
            }
            (SpeakerView::Sound, false) => {
                "These are the virtual speakers you hear for this layout. Drag one to \
                 move where that channel sounds from; nearer is louder."
            }
        })
        .size(13),
    );
    let items = placement_items(app, layout);
    let selected = app
        .speaker_selected
        .filter(|s| items.iter().any(|i| i.pick == *s));
    let field = canvas::Canvas::new(SpeakerField {
        items: items.clone(),
        selected,
    })
    .width(Length::Fill)
    .height(Length::Fixed(380.0));
    col = col.push(field);

    if let Some(pick) = selected {
        let spot = app.speaker_spot(pick);
        let name = match pick {
            SpeakerPick::Sound(slot) => channel_label(renderers::speakers::SLOT_CHANNELS[slot]),
            SpeakerPick::Real(ch) => channel_label(layout_detect::Channel::ALL[ch]),
        };
        let side = if spot.azimuth_deg.abs() < 0.5 {
            "straight ahead".to_owned()
        } else if spot.azimuth_deg.abs() > 179.5 {
            "straight behind".to_owned()
        } else {
            format!(
                "{:.0}° to your {}",
                spot.azimuth_deg.abs(),
                if spot.azimuth_deg > 0.0 {
                    "left"
                } else {
                    "right"
                }
            )
        };
        let height = if spot.elevation_deg.abs() < 0.5 {
            String::new()
        } else {
            format!(
                ", {:.0}° {}",
                spot.elevation_deg.abs(),
                if spot.elevation_deg > 0.0 {
                    "up"
                } else {
                    "down"
                }
            )
        };
        // Real speakers: what evening out the distances does to this one.
        let evened = match pick {
            SpeakerPick::Real(_) => {
                let far = items
                    .iter()
                    .map(|i| i.spot.distance_m)
                    .fold(renderers::SpeakerSpot::MIN_DISTANCE_M, f32::max);
                let delay = (far - spot.distance_m) / 343.0 * 1000.0;
                let level = 20.0 * (spot.distance_m / far).log10();
                if delay > 0.05 {
                    format!(" · delayed {delay:.1} ms, {level:+.1} dB to match the farthest")
                } else {
                    " · the farthest: others are matched to it".to_owned()
                }
            }
            SpeakerPick::Sound(_) => String::new(),
        };
        col = col.push(text(format!(
            "{name}: {:.2} m away, {side}{height}{evened}",
            spot.distance_m
        )));
        let height_spec = Spec {
            label: "Height",
            min: -30.0,
            max: 80.0,
            step: 1.0,
            unit: "°",
            scale: 1.0,
            help: "How far above (or below) ear level this speaker is.",
        };
        let distance_spec = Spec {
            label: "Distance",
            min: renderers::SpeakerSpot::MIN_DISTANCE_M,
            max: renderers::SpeakerSpot::MAX_DISTANCE_M,
            step: 0.05,
            unit: "m",
            scale: 1.0,
            help: "How far this speaker is from you.",
        };
        col = col.push(slider_row(
            height_spec,
            spot.elevation_deg,
            Message::SpeakerHeight,
        ));
        col = col.push(slider_row(
            distance_spec,
            spot.distance_m,
            Message::SpeakerDistance,
        ));
        let moved = items.iter().any(|i| i.pick == pick && i.moved);
        col = col.push(
            row![
                button(text("Back to its usual place"))
                    .style(button::secondary)
                    .on_press_maybe(moved.then_some(Message::SpeakerResetOne)),
            ]
            .spacing(10),
        );
    } else {
        col = col.push(text("Click a speaker to set its height and distance.").size(13));
    }
    let any_moved = items.iter().any(|i| i.moved);
    col = col.push(
        button(text(match view {
            SpeakerView::Sound => "Put every speaker of this layout back",
            SpeakerView::Real => "Put every speaker back to its standard spot",
        }))
        .style(button::secondary)
        .on_press_maybe(any_moved.then_some(Message::SpeakerResetAll)),
    );
    col.into()
}

#[derive(Debug, Clone)]
struct SpeakerItem {
    pick: SpeakerPick,
    label: &'static str,
    spot: renderers::SpeakerSpot,
    /// Placed by hand.
    moved: bool,
}

/// Top-down view of the listener with each speaker as a dot to drag:
/// direction all the way round, and distance.
struct SpeakerField {
    items: Vec<SpeakerItem>,
    selected: Option<SpeakerPick>,
}

#[derive(Default)]
struct SpeakerFieldState {
    dragging: Option<SpeakerPick>,
}

impl SpeakerField {
    /// Metres from the centre to the edge.
    fn range_m(&self) -> f32 {
        self.items
            .iter()
            .map(|i| i.spot.distance_m * 1.15)
            .fold(3.0f32, f32::max)
            .min(renderers::SpeakerSpot::MAX_DISTANCE_M * 1.05)
    }

    fn geometry(&self, size: iced::Size) -> (Point, f32) {
        let c = Point::new(size.width / 2.0, size.height / 2.0);
        let r = (size.width.min(size.height) / 2.0 - 24.0).max(10.0);
        (c, r / self.range_m())
    }

    fn to_point(c: Point, scale: f32, s: renderers::SpeakerSpot) -> Point {
        let rad = s.azimuth_deg.to_radians();
        // Up = straight ahead; azimuth positive = to your left.
        Point::new(
            c.x - rad.sin() * s.distance_m * scale,
            c.y - rad.cos() * s.distance_m * scale,
        )
    }

    fn from_point(c: Point, scale: f32, p: Point) -> (f32, f32) {
        let (dx, dy) = (p.x - c.x, p.y - c.y);
        let az = (-dx).atan2(-dy).to_degrees();
        (
            az,
            (dx.hypot(dy) / scale).clamp(
                renderers::SpeakerSpot::MIN_DISTANCE_M,
                renderers::SpeakerSpot::MAX_DISTANCE_M,
            ),
        )
    }
}

impl canvas::Program<Message> for SpeakerField {
    type State = SpeakerFieldState;

    fn update(
        &self,
        state: &mut SpeakerFieldState,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let canvas::Event::Mouse(ev) = event else {
            return None;
        };
        let (c, scale) = self.geometry(bounds.size());
        match ev {
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let p = cursor.position_in(bounds)?;
                let hit = self
                    .items
                    .iter()
                    .map(|i| (i.pick, Self::to_point(c, scale, i.spot).distance(p)))
                    .filter(|(_, d)| *d < 16.0)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(pick, _)| pick);
                state.dragging = hit;
                Some(canvas::Action::publish(Message::SpeakerSelect(hit)).and_capture())
            }
            mouse::Event::CursorMoved { .. } => {
                let pick = state.dragging?;
                let p = cursor.position()?;
                let (az, d) =
                    Self::from_point(c, scale, Point::new(p.x - bounds.x, p.y - bounds.y));
                Some(canvas::Action::publish(Message::SpeakerDrag(pick, az, d)).and_capture())
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                state.dragging.take()?;
                Some(canvas::Action::publish(Message::SpeakerDrop).and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &SpeakerFieldState,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let palette = theme.extended_palette();
        let (c, scale) = self.geometry(bounds.size());
        let faint = palette.background.strong.color;
        let text_color = palette.background.base.text;
        let label = |frame: &mut Frame, content: String, at: Point, size: f32, color: Color| {
            frame.fill_text(canvas::Text {
                content,
                position: at,
                color,
                size: iced::Pixels(size),
                align_x: iced::widget::text::Alignment::Center,
                align_y: iced::alignment::Vertical::Center,
                ..canvas::Text::default()
            });
        };
        // Distance rings every metre, and the usual 2 m circle.
        let range = self.range_m();
        let mut r = 1.0f32;
        while r <= range + 1e-3 {
            frame.stroke(
                &Path::circle(c, r * scale),
                Stroke::default().with_color(faint).with_width(1.0),
            );
            label(
                &mut frame,
                format!("{r:.0} m"),
                Point::new(c.x + r * scale - 12.0, c.y - 8.0),
                11.0,
                faint,
            );
            r += 1.0;
        }
        frame.stroke(
            &Path::line(
                Point::new(c.x, c.y - range * scale),
                Point::new(c.x, c.y + range * scale),
            ),
            Stroke::default().with_color(faint).with_width(1.0),
        );
        label(
            &mut frame,
            "Front".into(),
            Point::new(c.x, c.y - range * scale - 12.0),
            12.0,
            faint,
        );
        // The listener (nose = straight ahead).
        frame.fill(&Path::circle(c, 11.0), text_color);
        frame.fill(
            &Path::new(|b| {
                b.move_to(Point::new(c.x - 5.0, c.y - 9.0));
                b.line_to(Point::new(c.x, c.y - 17.0));
                b.line_to(Point::new(c.x + 5.0, c.y - 9.0));
                b.close();
            }),
            text_color,
        );
        for i in &self.items {
            let p = Self::to_point(c, scale, i.spot);
            let selected = self.selected == Some(i.pick);
            let color = if i.moved {
                palette.primary.strong.color
            } else {
                Color::from_rgb8(0x8a, 0xb4, 0xf8)
            };
            // A line to the listener, so the direction reads at a glance.
            frame.stroke(
                &Path::line(c, p),
                Stroke::default()
                    .with_color(Color { a: 0.25, ..color })
                    .with_width(1.0),
            );
            let raised = i.spot.elevation_deg > 20.0;
            let radius = if selected { 10.0 } else { 8.0 };
            if raised {
                // Height speakers: rings.
                frame.stroke(
                    &Path::circle(p, radius),
                    Stroke::default().with_color(color).with_width(3.0),
                );
            } else {
                frame.fill(&Path::circle(p, radius), color);
            }
            if selected {
                frame.stroke(
                    &Path::circle(p, radius + 4.0),
                    Stroke::default().with_color(text_color).with_width(2.0),
                );
            }
            // Name outside the dot, away from you.
            let rad = i.spot.azimuth_deg.to_radians();
            let (sx, sy) = (-rad.sin(), -rad.cos());
            label(
                &mut frame,
                i.label.to_owned(),
                Point::new(p.x + sx * 22.0, p.y + sy * 18.0),
                12.0,
                text_color,
            );
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &SpeakerFieldState,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.dragging.is_some() {
            return mouse::Interaction::Grabbing;
        }
        let Some(p) = cursor.position_in(bounds) else {
            return mouse::Interaction::default();
        };
        let (c, scale) = self.geometry(bounds.size());
        if self
            .items
            .iter()
            .any(|i| Self::to_point(c, scale, i.spot).distance(p) < 16.0)
        {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }
}

// ---------------------------------------------------------------- mixer

/// Profile choices for the mixer (Auto shows what it resolves to).
fn profile_picks(app: &App, resolved: &str) -> Vec<ProfilePick> {
    let mut v = vec![
        ProfilePick((ProfileChoice::Auto, format!("Auto ({resolved})"))),
        ProfilePick((
            ProfileChoice::Named(MAIN_PROFILE.to_owned()),
            MAIN_PROFILE.to_owned(),
        )),
    ];
    v.extend(
        app.settings
            .profiles
            .iter()
            .map(|p| ProfilePick((ProfileChoice::Named(p.name.clone()), p.name.clone()))),
    );
    v
}

fn monitor_picks(app: &App) -> Vec<MonitorPick> {
    let mut v = vec![
        MonitorPick((MonitorChoice::Auto, "Follow its window".to_owned())),
        MonitorPick((MonitorChoice::Front, "Full surround".to_owned())),
    ];
    v.extend(app.settings.monitors.monitors.iter().map(|m| {
        MonitorPick((
            MonitorChoice::Monitor(m.id.clone()),
            format!("Screen: {}", m.name),
        ))
    }));
    v
}

fn mixer(app: &App) -> Element<'_, Message> {
    let mut body = column![title("Mixer")].spacing(18);
    if let Some(note) = &app.mixer_note {
        body = body.push(section("Not available in this mode", text(note.as_str())));
        return body.into();
    }
    if app.mixer_rows.is_empty() {
        return body
            .push(section(
                "No apps yet",
                text("Apps that play through Open Surround since it started show up here."),
            ))
            .into();
    }
    for r in &app.mixer_rows {
        let mix = app.settings.app_mix(&r.id);
        let id = r.id.clone();
        let picks = profile_picks(app, &r.profile);
        let current_profile = picks.iter().find(|p| p.0.0 == mix.profile).cloned();
        let monitors = monitor_picks(app);
        let current_monitor = monitors.iter().find(|p| p.0.0 == mix.monitor).cloned();
        let status = if !r.playing {
            "Not playing".to_owned()
        } else if mix.passthrough {
            "Playing — pass-through".to_owned()
        } else {
            let screen = r.screen.as_ref().map_or_else(String::new, |id| {
                let name = app
                    .settings
                    .monitors
                    .monitors
                    .iter()
                    .find(|m| &m.id == id)
                    .map_or(id.as_str(), |m| m.name.as_str());
                format!(" — from {name}")
            });
            let what = if r.mono {
                " — mono".to_owned()
            } else {
                r.layout
                    .map_or_else(String::new, |l| format!(" — {}", l.name()))
            };
            format!("Playing{what}{screen}")
        };
        let (i1, i2, i3, i4) = (id.clone(), id.clone(), id.clone(), id.clone());
        let issue = crate::app_issues(app)
            .into_iter()
            .find(|(x, _)| x.id == r.id)
            .map(|(_, i)| i);
        let mut info = column![text(r.name.as_str()).size(17), text(status).size(12)].spacing(2);
        if let Some(i) = issue {
            let short = match i {
                AppIssue::CaptureFailed => "Can't pick up its sound",
                AppIssue::Mono => "Mono audio isn't supported",
                AppIssue::MonoProcessed => "Mono, playing with full surround",
                AppIssue::PassthroughImprovable => "Would sound better without pass-through",
                AppIssue::Nonstandard => "Unsupported channel layout",
                AppIssue::Stopped => "Stopped until its format changes",
            };
            let c = issue_color(i);
            info = info.push(text(short).size(12).color(Color::from_rgb(
                (c.r * 2.2).min(1.0),
                (c.g * 2.2).min(1.0),
                (c.b * 2.2).min(1.0),
            )));
        }
        let header = row![
            info.width(LABEL_WIDTH),
            progress_bar(0.0..=1.0, meter(r.peak)).girth(8),
            tooltip(
                button(text("Info"))
                    .style(button::secondary)
                    .on_press(Message::AppInfo(Some(id.clone()))),
                container(
                    text("See, live, what surround, the dynamic EQ and the rest do to this app's sound.")
                        .size(13)
                )
                .padding(8)
                .style(container::rounded_box),
                tooltip::Position::Top,
            ),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        let volume = row![
            text("Volume").width(LABEL_WIDTH),
            slider(0.0..=100.0, mix.volume * 100.0, move |v| {
                Message::MixVolume(i1.clone(), v / 100.0)
            })
            .step(1.0_f32)
            .width(Length::Fill),
            text(format!("{:.0} %", mix.volume * 100.0)).width(VALUE_WIDTH),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        let volume = explained(
            volume,
            "Volume",
            "This app's level in the mix (remembered for next time).",
        );
        let options = row![
            text("Profile"),
            pick_list(picks, current_profile, move |p| Message::MixProfile(
                i2.clone(),
                p.0.0
            )),
            text("Sound from"),
            pick_list(monitors, current_monitor, move |p| Message::MixMonitor(
                i3.clone(),
                p.0.0
            )),
            tooltip(
                checkbox(mix.passthrough)
                    .label("Pass-through")
                    .on_toggle(move |on| Message::MixPassthrough(i4.clone(), on)),
                container(text("Send this app's sound to your output untouched: no surround, EQ or screen placement.").size(13))
                    .padding(8)
                    .style(container::rounded_box),
                tooltip::Position::Top,
            ),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        // Individual bypass switches (all on while on pass-through).
        let mut bypass_row = row![text("Bypass").size(14)]
            .spacing(14)
            .align_y(Alignment::Center);
        for (part, label, tip) in [
            (
                crate::BypassPart::Surround,
                "Surround",
                "Play the app's own channels: no virtual surround or room.",
            ),
            (
                crate::BypassPart::Eq,
                "EQ",
                "Skip the parametric EQ for this app.",
            ),
            (
                crate::BypassPart::Dynamic,
                "Dynamic EQ",
                "Skip the dynamic EQ preset for this app.",
            ),
            (
                crate::BypassPart::Placement,
                "Screen placement",
                "Keep full surround on any screen.",
            ),
        ] {
            let on = mix.passthrough || part.get(&mix.bypass);
            let id = id.clone();
            let mut cb = checkbox(on).label(label).size(16).text_size(14);
            if !mix.passthrough {
                cb = cb.on_toggle(move |v| Message::MixBypass(id.clone(), part, v));
            }
            bypass_row = bypass_row.push(tooltip(
                cb,
                container(text(tip).size(13))
                    .padding(8)
                    .style(container::rounded_box),
                tooltip::Position::Top,
            ));
        }
        body = body.push(
            container(column![header, volume, options, bypass_row].spacing(10))
                .padding(16)
                .width(Length::Fill)
                .style(container::rounded_box),
        );
    }
    body.push(
        text("Settings for each app are remembered for next time. Pass-through sends an app's sound to your output unprocessed.")
            .size(12),
    )
    .into()
}

// ---------------------------------------------------------------- screens

/// Screen pixels → canvas pixels.
#[derive(Debug, Clone, Copy)]
struct View {
    scale: f32,
    min_x: f32,
    min_y: f32,
    ox: f32,
    oy: f32,
}

impl View {
    fn fit(ms: &[presets::mix::MonitorPos], size: iced::Size) -> Self {
        const PAD: f32 = 28.0;
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for m in ms {
            x0 = x0.min(m.x);
            y0 = y0.min(m.y);
            x1 = x1.max(m.x + m.width);
            y1 = y1.max(m.y + m.height);
        }
        if ms.is_empty() {
            (x0, y0, x1, y1) = (0.0, 0.0, 1920.0, 1080.0);
        }
        // Room to drag a screen past the current edges.
        let (bw, bh) = ((x1 - x0) * 1.3, (y1 - y0) * 1.5);
        let scale = ((size.width - 2.0 * PAD) / bw)
            .min((size.height - 2.0 * PAD) / bh)
            .max(1e-3);
        Self {
            scale,
            min_x: x0,
            min_y: y0,
            ox: (size.width - (x1 - x0) * scale) / 2.0,
            oy: (size.height - (y1 - y0) * scale) / 2.0,
        }
    }

    fn to_canvas(self, x: f32, y: f32) -> Point {
        Point::new(
            (x - self.min_x) * self.scale + self.ox,
            (y - self.min_y) * self.scale + self.oy,
        )
    }

    fn to_screen(self, p: Point) -> (f32, f32) {
        (
            (p.x - self.ox) / self.scale + self.min_x,
            (p.y - self.oy) / self.scale + self.min_y,
        )
    }
}

/// The monitor arrangement: drag screens to where they are around you.
struct Arrangement<'a> {
    layout: &'a presets::mix::MonitorLayout,
    selected: Option<&'a str>,
    connected: Vec<&'a str>,
}

#[derive(Default)]
struct DragState {
    drag: Option<(String, f32, f32, View)>,
}

impl canvas::Program<Message> for Arrangement<'_> {
    type State = DragState;

    fn update(
        &self,
        state: &mut DragState,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let canvas::Event::Mouse(ev) = event else {
            return None;
        };
        match ev {
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let p = cursor.position_in(bounds)?;
                let view = View::fit(&self.layout.monitors, bounds.size());
                let (sx, sy) = view.to_screen(p);
                let hit = self.layout.monitors.iter().rev().find(|m| {
                    sx >= m.x && sx <= m.x + m.width && sy >= m.y && sy <= m.y + m.height
                });
                let id = hit.map(|m| {
                    state.drag = Some((m.id.clone(), sx - m.x, sy - m.y, view));
                    m.id.clone()
                });
                Some(canvas::Action::publish(Message::MonitorSelect(id)).and_capture())
            }
            mouse::Event::CursorMoved { .. } => {
                let (id, gx, gy, view) = state.drag.clone()?;
                let p = cursor.position()?;
                let (sx, sy) = view.to_screen(Point::new(p.x - bounds.x, p.y - bounds.y));
                Some(
                    canvas::Action::publish(Message::MonitorMoved(id, sx - gx, sy - gy))
                        .and_capture(),
                )
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                state.drag.take()?;
                Some(canvas::Action::request_redraw().and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &DragState,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let palette = theme.extended_palette();
        // Keep the view still while dragging so the screen follows the mouse.
        let view = state
            .drag
            .as_ref()
            .map_or_else(|| View::fit(&self.layout.monitors, bounds.size()), |d| d.3);
        let front = self.layout.front_monitor().map(|m| m.id.as_str());
        for m in &self.layout.monitors {
            let tl = view.to_canvas(m.x, m.y);
            let size = iced::Size::new(m.width * view.scale, m.height * view.scale);
            let rect = Path::rectangle(tl, size);
            let is_front = front == Some(m.id.as_str());
            let fill = if is_front {
                palette.primary.weak.color
            } else {
                palette.background.strong.color
            };
            frame.fill(&rect, fill);
            let selected = self.selected == Some(m.id.as_str());
            frame.stroke(
                &rect,
                Stroke::default()
                    .with_color(if selected {
                        palette.primary.strong.color
                    } else {
                        palette.background.weak.color
                    })
                    .with_width(if selected { 3.0 } else { 1.5 }),
            );
            let mut label = m.name.clone();
            if is_front {
                label.push_str("\nStraight ahead");
            } else if let Some(p) = self.layout.placement_for(&m.id) {
                label.push_str(&format!("\n{}", direction(p)));
            }
            if !self.connected.is_empty() && !self.connected.contains(&m.id.as_str()) {
                label.push_str("\n(not connected)");
            }
            frame.fill_text(canvas::Text {
                content: label,
                position: Point::new(tl.x + size.width / 2.0, tl.y + size.height / 2.0),
                max_width: size.width - 8.0,
                color: palette.background.base.text,
                size: iced::Pixels(13.0),
                align_x: iced::widget::text::Alignment::Center,
                align_y: iced::alignment::Vertical::Center,
                ..canvas::Text::default()
            });
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &DragState,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.drag.is_some() {
            return mouse::Interaction::Grabbing;
        }
        let Some(p) = cursor.position_in(bounds) else {
            return mouse::Interaction::default();
        };
        let (sx, sy) = View::fit(&self.layout.monitors, bounds.size()).to_screen(p);
        if self
            .layout
            .monitors
            .iter()
            .any(|m| sx >= m.x && sx <= m.x + m.width && sy >= m.y && sy <= m.y + m.height)
        {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }
}

/// Top-down view of the listener with every screen as a dot: drag a dot
/// to where that screen really is, all the way round, near or far.
struct AroundYou<'a> {
    layout: &'a presets::mix::MonitorLayout,
    selected: Option<&'a str>,
}

#[derive(Default)]
struct CircleState {
    dragging: Option<String>,
}

impl AroundYou<'_> {
    /// Metres shown from the centre to the edge.
    fn range_m(&self) -> f32 {
        self.layout
            .monitors
            .iter()
            .filter_map(|m| self.layout.around_of(&m.id))
            .map(|a| a.distance_m * 1.15)
            .fold(2.0f32, f32::max)
            .min(presets::mix::MAX_DISTANCE_M * 1.05)
    }

    fn geometry(&self, size: iced::Size) -> (Point, f32) {
        let c = Point::new(size.width / 2.0, size.height / 2.0);
        let r = (size.width.min(size.height) / 2.0 - 22.0).max(10.0);
        (c, r / self.range_m())
    }

    fn to_point(c: Point, scale: f32, a: presets::mix::Around) -> Point {
        let rad = a.azimuth_deg.to_radians();
        // Up = straight ahead; azimuth positive = to your left.
        Point::new(
            c.x - rad.sin() * a.distance_m * scale,
            c.y - rad.cos() * a.distance_m * scale,
        )
    }

    fn from_point(c: Point, scale: f32, p: Point) -> (f32, f32) {
        let (dx, dy) = (p.x - c.x, p.y - c.y);
        let az = (-dx).atan2(-dy).to_degrees();
        (az, (dx.hypot(dy) / scale).max(presets::mix::MIN_DISTANCE_M))
    }
}

impl canvas::Program<Message> for AroundYou<'_> {
    type State = CircleState;

    fn update(
        &self,
        state: &mut CircleState,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let canvas::Event::Mouse(ev) = event else {
            return None;
        };
        let (c, scale) = self.geometry(bounds.size());
        match ev {
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let p = cursor.position_in(bounds)?;
                let hit = self
                    .layout
                    .monitors
                    .iter()
                    .filter_map(|m| Some((m, self.layout.around_of(&m.id)?)))
                    .map(|(m, a)| (m, Self::to_point(c, scale, a).distance(p)))
                    .filter(|(_, d)| *d < 16.0)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(m, _)| m.id.clone());
                state.dragging.clone_from(&hit);
                Some(canvas::Action::publish(Message::MonitorSelect(hit)).and_capture())
            }
            mouse::Event::CursorMoved { .. } => {
                let id = state.dragging.clone()?;
                let p = cursor.position()?;
                let (az, d) =
                    Self::from_point(c, scale, Point::new(p.x - bounds.x, p.y - bounds.y));
                Some(canvas::Action::publish(Message::MonitorAround(id, az, d)).and_capture())
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                state.dragging.take()?;
                Some(canvas::Action::request_redraw().and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &CircleState,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let palette = theme.extended_palette();
        let (c, scale) = self.geometry(bounds.size());
        let faint = palette.background.strong.color;
        let label = |frame: &mut Frame, content: String, at: Point, size: f32, color: Color| {
            frame.fill_text(canvas::Text {
                content,
                position: at,
                color,
                size: iced::Pixels(size),
                align_x: iced::widget::text::Alignment::Center,
                align_y: iced::alignment::Vertical::Center,
                ..canvas::Text::default()
            });
        };
        // Distance rings every half metre.
        let range = self.range_m();
        let mut r = 0.5f32;
        while r <= range + 1e-3 {
            frame.stroke(
                &Path::circle(c, r * scale),
                Stroke::default().with_color(faint).with_width(1.0),
            );
            label(
                &mut frame,
                format!("{r:.1} m"),
                Point::new(c.x + r * scale - 16.0, c.y - 8.0),
                11.0,
                faint,
            );
            r += 0.5;
        }
        // Front / behind guide and the listener (nose = straight ahead).
        frame.stroke(
            &Path::line(
                Point::new(c.x, c.y - range * scale),
                Point::new(c.x, c.y + range * scale),
            ),
            Stroke::default().with_color(faint).with_width(1.0),
        );
        label(
            &mut frame,
            "Front".into(),
            Point::new(c.x, c.y - range * scale - 10.0),
            12.0,
            faint,
        );
        label(
            &mut frame,
            "Behind".into(),
            Point::new(c.x, c.y + range * scale + 10.0),
            12.0,
            faint,
        );
        let head = palette.background.base.text;
        frame.fill(&Path::circle(c, 11.0), head);
        frame.fill(
            &Path::new(|b| {
                b.move_to(Point::new(c.x - 5.0, c.y - 9.0));
                b.line_to(Point::new(c.x, c.y - 17.0));
                b.line_to(Point::new(c.x + 5.0, c.y - 9.0));
                b.close();
            }),
            head,
        );
        let front = self.layout.front_monitor().map(|m| m.id.as_str());
        for m in &self.layout.monitors {
            let Some(a) = self.layout.around_of(&m.id) else {
                continue;
            };
            let p = Self::to_point(c, scale, a);
            // The screen itself: a bar its real width, facing you.
            let (w_m, _) = m.size_m();
            let rad = a.azimuth_deg.to_radians();
            let (tx, ty) = (
                rad.cos() * w_m / 2.0 * scale,
                -rad.sin() * w_m / 2.0 * scale,
            );
            let is_front = front == Some(m.id.as_str());
            let selected = self.selected == Some(m.id.as_str());
            let color = if is_front {
                palette.primary.strong.color
            } else if m.around.is_some() {
                Color::from_rgb8(0x8a, 0xb4, 0xf8)
            } else {
                faint
            };
            frame.stroke(
                &Path::line(
                    Point::new(p.x - tx, p.y - ty),
                    Point::new(p.x + tx, p.y + ty),
                ),
                Stroke::default().with_color(color).with_width(4.0),
            );
            frame.fill(&Path::circle(p, if selected { 9.0 } else { 7.0 }), color);
            if selected {
                frame.stroke(
                    &Path::circle(p, 12.0),
                    Stroke::default()
                        .with_color(palette.primary.strong.color)
                        .with_width(2.0),
                );
            }
            // Outside the screen, away from you; side labels start at
            // the screen and run outward.
            let (sx, sy) = (-rad.sin(), -rad.cos());
            let align = if sx < -0.4 {
                iced::widget::text::Alignment::Right
            } else if sx > 0.4 {
                iced::widget::text::Alignment::Left
            } else {
                iced::widget::text::Alignment::Center
            };
            frame.fill_text(canvas::Text {
                content: m.name.clone(),
                position: Point::new(p.x + sx * 22.0, p.y + sy * 22.0),
                color: palette.background.base.text,
                size: iced::Pixels(12.0),
                align_x: align,
                align_y: iced::alignment::Vertical::Center,
                ..canvas::Text::default()
            });
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &CircleState,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.dragging.is_some() {
            return mouse::Interaction::Grabbing;
        }
        let Some(p) = cursor.position_in(bounds) else {
            return mouse::Interaction::default();
        };
        let (c, scale) = self.geometry(bounds.size());
        let near = self.layout.monitors.iter().any(|m| {
            self.layout
                .around_of(&m.id)
                .is_some_and(|a| Self::to_point(c, scale, a).distance(p) < 16.0)
        });
        if near {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }
}

/// "1.20 m, 35° to your left".
fn where_around(a: presets::mix::Around) -> String {
    let side = match a.azimuth_deg {
        x if x.abs() <= 0.5 => "straight ahead".to_owned(),
        x if (x.abs() - 180.0).abs() <= 0.5 => "straight behind".to_owned(),
        x if x > 0.0 => format!("{x:.0}° to your left"),
        x => format!("{:.0}° to your right", -x),
    };
    format!("{:.2} m away, {side}", a.distance_m)
}

/// "35° left, 10° up".
fn direction(p: renderers::Placement) -> String {
    let side = match p.azimuth_deg {
        a if a > 0.5 => format!("{a:.0}° left"),
        a if a < -0.5 => format!("{:.0}° right", -a),
        _ => "centre".to_owned(),
    };
    match p.elevation_deg {
        e if e > 0.5 => format!("{side}, {e:.0}° up"),
        e if e < -0.5 => format!("{side}, {:.0}° down", -e),
        _ => side,
    }
}

/// Every saved screen with whether it's connected, to select, hide or
/// remove it (old entries can't always be picked out on the canvas when
/// they sit on top of each other), and the hidden ones to show again.
fn screen_list(app: &App) -> Element<'_, Message> {
    let l = &app.settings.monitors;
    let connected = |id: &str| app.detected.iter().any(|d| d.id == id);
    let gone = l.monitors.iter().filter(|m| !connected(&m.id)).count();
    let mut list = column![].spacing(6);
    for m in &l.monitors {
        let on = connected(&m.id);
        let front = l.front_monitor().is_some_and(|f| f.id == m.id);
        let selected = app.monitor_selected.as_deref() == Some(m.id.as_str());
        let mut status = String::from(if on { "Connected" } else { "Not connected" });
        if front {
            status.push_str(" · straight ahead");
        }
        let mut r = row![
            column![
                text(m.name.as_str()).size(14),
                text(format!("{status} · {} × {} · {}", m.width, m.height, m.id)).size(12),
            ]
            .spacing(2)
            .width(Length::Fill),
            button(text(if selected { "Selected" } else { "Select" }))
                .style(button::secondary)
                .on_press_maybe((!selected).then(|| Message::MonitorSelect(Some(m.id.clone())))),
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        r = if on {
            r.push(
                tooltip(
                    button(text("Hide"))
                        .style(button::secondary)
                        .on_press(Message::MonitorHide(m.id.clone())),
                    container(text("Leave this screen out of the arrangement and of placement. You can show it again below.").size(13))
                        .padding(8)
                        .style(container::rounded_box),
                    tooltip::Position::Top,
                ),
            )
        } else {
            r.push(
                button(text("Remove"))
                    .style(button::danger)
                    .on_press(Message::MonitorRemove(m.id.clone())),
            )
        };
        list = list.push(r);
    }
    if gone > 0 {
        list = list.push(row![
            space().width(Length::Fill),
            button(text(format!("Remove all not connected ({gone})")))
                .style(button::danger)
                .on_press(Message::MonitorRemoveDisconnected),
        ]);
    }
    if !l.hidden.is_empty() {
        list = list.push(text("Hidden").size(14));
        for h in &l.hidden {
            list = list.push(
                row![
                    text(h.name.as_str()).width(Length::Fill),
                    button(text("Show"))
                        .style(button::secondary)
                        .on_press(Message::MonitorShow(h.id.clone())),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            );
        }
    }
    section("Your screens", list)
}

fn screens(app: &App) -> Element<'_, Message> {
    use crate::platform::WindowStatus as W;
    let l = &app.settings.monitors;
    let status = match &app.window_status {
        W::Tracking => "Apps follow their windows: an app on a side screen sounds from that side.".to_owned(),
        W::Starting => "Starting window tracking…".to_owned(),
        W::NeedsRelogin => "Window tracking is installed. GNOME loads it after you log out and back in once; until then, pick each app's screen in the Mixer.".to_owned(),
        W::ManualOnly => "This session can't report window positions (X11), so arrange your screens here and pick each app's screen in the Mixer.".to_owned(),
        W::Unsupported(d) => format!("Window tracking isn't available on {d}. Arrange your screens here and pick each app's screen in the Mixer."),
        W::Failed(e) => format!("Window tracking failed: {e}. You can still pick each app's screen in the Mixer."),
    };
    let arrangement = canvas::Canvas::new(Arrangement {
        layout: l,
        selected: app.monitor_selected.as_deref(),
        connected: app.detected.iter().map(|d| d.id.as_str()).collect(),
    })
    .width(Length::Fill)
    .height(320);

    let around = canvas::Canvas::new(AroundYou {
        layout: l,
        selected: app.monitor_selected.as_deref(),
    })
    .width(Length::Fill)
    .height(420);

    let mut body = column![title("Screens")].spacing(14);
    if let Some(note) = &app.mixer_note {
        body = body.push(section("Not available in this mode", text(note.as_str())));
    }
    body = body.push(
        column![
            text(status).size(13),
            toggler(l.enabled)
                .label("Play apps from their screen")
                .on_toggle(Message::MonitorsEnabled),
            text("Apps on the straight-ahead screen, and apps with no window, keep full surround.")
                .size(12),
        ]
        .spacing(10),
    );
    body = body.push(section(
        "Arrangement",
        column![
            container(arrangement)
                .style(container::rounded_box)
                .width(Length::Fill),
            text("Which screen is which, as on your desk: drag them side by side, above or below each other. Height here sets how high a screen sounds.")
                .size(12),
        ]
        .spacing(8),
    ));
    body = body.push(section(
        "Around you",
        column![
            container(around)
                .style(container::rounded_box)
                .width(Length::Fill),
            text("Seen from above, you in the middle. Drag each screen to where it really is, beside or even behind you, and as near or far as it sits. Its distance and size set how wide and how loud it sounds. Screens you haven't moved here (grey) follow the arrangement above.")
                .size(12),
        ]
        .spacing(8),
    ));

    let selected = app
        .monitor_selected
        .as_ref()
        .and_then(|id| l.monitors.iter().find(|m| &m.id == id));
    if let Some(m) = selected {
        let id = m.id.clone();
        let is_front = l.front_monitor().is_some_and(|f| f.id == m.id);
        let connected = app.detected.iter().any(|d| d.id == m.id);
        let mut controls = row![
            button(text(if is_front {
                "Straight ahead ✓"
            } else {
                "Make straight ahead"
            }))
            .on_press_maybe((!is_front).then(|| Message::MonitorFront(id.clone()))),
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        let diagonals: Vec<DiagonalPick> = [
            13.0, 15.6, 17.0, 21.5, 24.0, 27.0, 32.0, 34.0, 38.0, 42.0, 48.0, 55.0, 65.0, 77.0,
        ]
        .into_iter()
        .map(DiagonalPick)
        .collect();
        let i0 = id.clone();
        controls = controls.push(text("Screen size")).push(pick_list(
            diagonals,
            Some(DiagonalPick(m.diagonal_in)),
            move |d| Message::MonitorDiagonal(i0.clone(), d.0),
        ));
        if !connected {
            let sizes: Vec<SizePick> = [
                (1920.0, 1080.0),
                (2560.0, 1440.0),
                (3440.0, 1440.0),
                (3840.0, 2160.0),
                (1080.0, 1920.0),
            ]
            .into_iter()
            .map(SizePick)
            .collect();
            let i1 = id.clone();
            controls = controls
                .push(text("Pixels"))
                .push(pick_list(
                    sizes,
                    Some(SizePick((m.width, m.height))),
                    move |s| Message::MonitorSize(i1.clone(), s.0.0, s.0.1),
                ))
                .push(
                    button(text("Remove"))
                        .style(button::danger)
                        .on_press(Message::MonitorRemove(id.clone())),
                );
        }
        let mut info = column![controls].spacing(10);
        if let Some(a) = l.around_of(&m.id) {
            let mut line = row![
                text(format!(
                    "{}{}",
                    where_around(a),
                    if m.around.is_some() {
                        ""
                    } else {
                        " (from the arrangement)"
                    }
                ))
                .size(13)
            ]
            .spacing(10)
            .align_y(Alignment::Center);
            if let Some(p) = l.placement_for(&m.id) {
                line = line.push(
                    text(format!(
                        "Sounds {}, {:.0}° wide, {:+.1} dB",
                        direction(p),
                        p.width_deg,
                        20.0 * p.level.max(1e-6).log10()
                    ))
                    .size(13),
                );
            }
            if m.around.is_some() {
                line = line.push(
                    button(text("Follow the arrangement again"))
                        .style(button::text)
                        .on_press(Message::MonitorAroundClear(Some(id.clone()))),
                );
            }
            info = info.push(line);
        }
        body = body.push(section(m.name.as_str(), info));
    }

    body = body.push(screen_list(app));

    body = body.push(section(
        "Sound",
        column![
            slider_row(
                fields::Spec {
                    label: "Farthest screen at",
                    min: 10.0,
                    max: 150.0,
                    step: 1.0,
                    unit: "°",
                    scale: 1.0,
                    help: "For screens not placed around you: how far round the farthest one sits.",
                },
                l.spread_deg,
                Message::MonitorSpread
            ),
            toggler(l.distance_loss_enabled)
                .label("Farther screens sound quieter")
                .on_toggle(Message::MonitorDistanceLossEnabled),
            {
                let row = slider_row(
                    fields::Spec {
                        label: "Distance loss",
                        min: 0.0,
                        max: 2.0,
                        step: 0.05,
                        unit: "%",
                        scale: 100.0,
                        help: "How much quieter a screen farther than the straight-ahead one sounds (and louder if nearer). 100 % is natural: 6 dB per doubling of distance. Applies to screens placed around you.",
                    },
                    l.distance_loss,
                    Message::MonitorDistanceLoss,
                );
                if l.distance_loss_enabled {
                    row
                } else {
                    container(row).style(|_t: &Theme| container::Style {
                        text_color: Some(Color::from_rgb8(0x80, 0x80, 0x88)),
                        ..container::Style::default()
                    })
                    .into()
                }
            },
            row![
                button(text("Add a screen")).on_press(Message::MonitorAdd),
                button(text("Reset to the desktop's arrangement"))
                    .style(button::secondary)
                    .on_press_maybe((!app.detected.is_empty()).then_some(Message::MonitorsReset)),
                button(text("Clear the around-you positions"))
                    .style(button::secondary)
                    .on_press_maybe(
                        l.monitors
                            .iter()
                            .any(|m| m.around.is_some())
                            .then_some(Message::MonitorAroundClear(None))
                    ),
            ]
            .spacing(10),
        ]
        .spacing(10),
    ));
    body.into()
}

// ---------------------------------------------------------------- profiles

fn profiles(app: &App) -> Element<'_, Message> {
    let s = &app.settings;
    let mut list = column![].spacing(4);
    for (i, p) in s.profiles.iter().enumerate() {
        list = list.push(
            button(text(p.name.as_str()))
                .width(Length::Fill)
                .style(if i == app.profile_selected {
                    button::primary
                } else {
                    button::text
                })
                .on_press(Message::ProfileSelect(i)),
        );
    }
    list = list.push(
        row![
            button(text("New")).on_press(Message::ProfileNew),
            button(text("Duplicate"))
                .style(button::secondary)
                .on_press_maybe((!s.profiles.is_empty()).then_some(Message::ProfileDuplicate)),
        ]
        .spacing(8),
    );

    let detail: Element<'_, Message> = match s.profiles.get(app.profile_selected) {
        None => text("No profiles. Press New to make one from the main settings.").into(),
        Some(p) => {
            let mut slots = vec![SlotChoice((None, "EQ off".to_owned()))];
            slots.extend(
                s.eq_slots
                    .iter()
                    .enumerate()
                    .map(|(i, e)| SlotChoice((Some(i), e.name.clone()))),
            );
            let slot = slots.iter().find(|c| c.0.0 == p.eq_slot).cloned();
            let presets: Vec<PresetChoice> = [None]
                .into_iter()
                .chain(PresetKind::ALL.iter().copied().map(Some))
                .map(PresetChoice)
                .collect();
            column![
                row![
                    text("Name").width(LABEL_WIDTH),
                    text_input("Profile name", &app.profile_name_buffer)
                        .on_input(Message::ProfileRenameInput)
                        .on_submit(Message::ProfileRename),
                    button(text("Rename"))
                        .style(button::secondary)
                        .on_press(Message::ProfileRename),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
                row![
                    text("EQ slot").width(LABEL_WIDTH),
                    pick_list(slots, slot, |c| Message::ProfileEq(c.0.0)),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
                row![
                    text("Dynamic preset").width(LABEL_WIDTH),
                    pick_list(presets, Some(PresetChoice(p.dynamic)), |c| {
                        Message::ProfileDynamic(c.0)
                    }),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
                row![
                    button(text("Edit surround sliders…")).on_press(Message::ProfileEditSliders),
                    button(text("Delete"))
                        .style(button::danger)
                        .on_press(Message::ProfileDelete),
                ]
                .spacing(10),
            ]
            .spacing(10)
            .into()
        }
    };

    let mut names = vec![NamePick(MAIN_PROFILE.to_owned())];
    names.extend(s.profiles.iter().map(|p| NamePick(p.name.clone())));
    let cp = &s.category_profiles;
    let mut auto = column![
        text("In Auto mode each app gets the profile for its category, unless you pick one in the Mixer.")
            .size(13)
    ]
    .spacing(10);
    for (cat, label, cur) in [
        (Category::Music, "Music apps", &cp.music),
        (Category::Game, "Games", &cp.game),
        (Category::Movie, "Video apps", &cp.movie),
    ] {
        let shown = if s.profile(cur).is_some() {
            cur.clone()
        } else {
            MAIN_PROFILE.to_owned()
        };
        auto = auto.push(
            row![
                text(label).width(LABEL_WIDTH),
                pick_list(names.clone(), Some(NamePick(shown)), move |n| {
                    Message::CategoryProfile(cat, n.0)
                }),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        );
    }

    column![
        title("Profiles"),
        text("A profile is a named set of surround sliders, an EQ slot and a dynamic preset that apps can use.")
            .size(13),
        row![
            container(list).width(SIDEBAR_WIDTH),
            section("Profile", detail),
        ]
        .spacing(16),
        section("Auto mode", auto),
    ]
    .spacing(18)
    .into()
}

// ---------------------------------------------------------------- EQ

struct EqGraph<'a> {
    eq: &'a eq::ParametricEq,
}

impl canvas::Program<Message> for EqGraph<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        const RANGE_DB: f32 = 18.0;
        let mut frame = Frame::new(renderer, bounds.size());
        let palette = theme.extended_palette();
        let (w, h) = (bounds.width, bounds.height);
        let x_of = |f: f32| (f / 20.0).log10() / 3.0 * w;
        let y_of = |db: f32| h / 2.0 - db.clamp(-RANGE_DB, RANGE_DB) / RANGE_DB * (h / 2.0 - 4.0);
        let grid = Stroke::default()
            .with_color(palette.background.strong.color)
            .with_width(1.0);
        for f in [100.0, 1000.0, 10_000.0] {
            frame.stroke(
                &Path::line(Point::new(x_of(f), 0.0), Point::new(x_of(f), h)),
                grid,
            );
        }
        for d in [-12.0, 0.0, 12.0] {
            frame.stroke(
                &Path::line(Point::new(0.0, y_of(d)), Point::new(w, y_of(d))),
                grid,
            );
        }
        let curve = Path::new(|b| {
            for i in 0..=240 {
                let f = 20.0 * 1000f32.powf(i as f32 / 240.0);
                let p = Point::new(x_of(f), y_of(self.eq.response_db(f, 48_000.0)));
                if i == 0 {
                    b.move_to(p);
                } else {
                    b.line_to(p);
                }
            }
        });
        frame.stroke(
            &curve,
            Stroke::default()
                .with_color(palette.primary.strong.color)
                .with_width(2.0),
        );
        vec![frame.into_geometry()]
    }
}

fn eq_screen(app: &App) -> Element<'_, Message> {
    let s = &app.settings;
    let mut slots = column![].spacing(4);
    for (i, slot) in s.eq_slots.iter().enumerate() {
        let active = s.active_eq_slot == Some(i);
        let label = if active {
            format!("● {}", slot.name)
        } else {
            slot.name.clone()
        };
        slots = slots.push(
            button(text(label))
                .width(Length::Fill)
                .style(if i == app.eq_selected {
                    button::primary
                } else {
                    button::text
                })
                .on_press(Message::EqSelect(i)),
        );
    }
    let slot_actions = column![
        row![
            button(text("New"))
                .style(button::secondary)
                .on_press(Message::EqNew),
            button(text("Duplicate"))
                .style(button::secondary)
                .on_press(Message::EqDuplicate),
        ]
        .spacing(6),
        row![
            button(text("Delete"))
                .style(button::danger)
                .on_press(Message::EqDelete),
            button(text("Import…"))
                .style(button::secondary)
                .on_press(Message::PickFile(FilePurpose::ImportPreset)),
        ]
        .spacing(6),
    ]
    .spacing(6);
    let left = container(column![text("EQ slots").size(17), slots, slot_actions].spacing(10))
        .padding(16)
        .width(240)
        .style(container::rounded_box);

    let right: Element<'_, Message> = match s.eq_slots.get(app.eq_selected) {
        None => section("No EQ slot", text("Create a slot to start.")),
        Some(slot) => {
            let mut options = vec![SlotChoice((None, "Off".into()))];
            options.extend(
                s.eq_slots
                    .iter()
                    .enumerate()
                    .map(|(i, x)| SlotChoice((Some(i), x.name.clone()))),
            );
            let current = options.iter().find(|o| o.0.0 == s.active_eq_slot).cloned();
            let header = column![
                row![
                    text("Name").width(80),
                    text_input("Slot name", &app.rename_buffer)
                        .on_input(Message::EqRenameInput)
                        .on_submit(Message::EqRename),
                    button(text("Rename"))
                        .style(button::secondary)
                        .on_press(Message::EqRename),
                    button(text("Export…"))
                        .style(button::secondary)
                        .on_press(Message::PickFile(FilePurpose::ExportEqSlot)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                row![
                    text("Active EQ").width(80),
                    pick_list(options, current, |c: SlotChoice| Message::EqActive(c.0.0)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            ]
            .spacing(10);
            let preamp = Spec {
                label: "Preamp",
                min: -30.0,
                max: 12.0,
                step: 0.1,
                unit: "dB",
                scale: 1.0,
                help: "Level before the equalizer.",
            };
            let graph = canvas::Canvas::new(EqGraph { eq: &slot.eq })
                .width(Length::Fill)
                .height(170);
            let mut bands = column![].spacing(8);
            for (i, b) in slot.eq.bands.iter().enumerate() {
                let types: Vec<BandTypeChoice> =
                    BandType::ALL.iter().map(|t| BandTypeChoice(*t)).collect();
                bands = bands.push(
                    container(
                        column![
                            row![
                                checkbox(b.enabled).on_toggle(move |e| Message::BandEnabled(i, e)),
                                pick_list(types, Some(BandTypeChoice(b.kind)), move |t| {
                                    Message::BandType(i, t.0)
                                }),
                                text(format!("{:.0} Hz", b.freq_hz)).width(90),
                                explained(
                                    slider(
                                        0.0..=1000.0,
                                        fields::freq_to_pos(b.freq_hz),
                                        move |p| { Message::BandFreqPos(i, p) }
                                    )
                                    .width(Length::Fill),
                                    "Frequency",
                                    "Where this band works, from deep bass to high treble."
                                ),
                                button(text("Remove"))
                                    .style(button::text)
                                    .on_press(Message::BandRemove(i)),
                            ]
                            .spacing(10)
                            .align_y(Alignment::Center),
                            row![
                                text("Gain").width(40),
                                explained(
                                    slider(-24.0..=24.0, b.gain_db, move |g| Message::BandGain(
                                        i, g
                                    ))
                                    .step(0.1_f32),
                                    "Gain",
                                    "How much this band boosts or cuts."
                                ),
                                text(format!("{:+.1} dB", b.gain_db)).width(70),
                                text("Q").width(20),
                                explained(
                                    slider(0.1..=10.0, b.q.clamp(0.1, 10.0), move |q| {
                                        Message::BandQ(i, q)
                                    })
                                    .step(0.01_f32),
                                    "Q",
                                    "How wide a range of frequencies this band affects."
                                ),
                                text(format!("{:.2}", b.q)).width(50),
                            ]
                            .spacing(10)
                            .align_y(Alignment::Center),
                        ]
                        .spacing(6),
                    )
                    .padding(10)
                    .style(container::bordered_box),
                );
            }
            column![
                section("Slot", header),
                section(
                    "Response",
                    column![
                        graph,
                        row![
                            slider_row(preamp, slot.eq.preamp_db, Message::EqPreamp),
                            button(text("Auto preamp"))
                                .style(button::secondary)
                                .on_press(Message::EqAutoPreamp),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    ]
                    .spacing(10),
                ),
                section(
                    "Bands",
                    column![
                        bands,
                        button(text("Add band"))
                            .style(button::secondary)
                            .on_press(Message::BandAdd)
                    ]
                    .spacing(10),
                ),
                headphone_section(app),
            ]
            .spacing(14)
            .width(Length::Fill)
            .into()
        }
    };

    column![title("EQ"), row![left, right].spacing(14)]
        .spacing(18)
        .into()
}

fn headphone_section(app: &App) -> Element<'_, Message> {
    let body: Element<'_, Message> = match &app.settings.headphone_correction {
        Some(h) => row![
            text(format!(
                "{} — {} bands, preamp {:.1} dB",
                h.name,
                h.eq.bands.len(),
                h.eq.preamp_db
            ))
            .width(Length::Fill),
            button(text("Replace…"))
                .style(button::secondary)
                .on_press(Message::PickFile(FilePurpose::HeadphoneEq)),
            button(text("Remove"))
                .style(button::danger)
                .on_press(Message::HeadphoneClear),
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .into(),
        None => row![
            text(
                "Load an AutoEq ParametricEQ.txt for your headphones (applied in headphone mode)."
            )
            .width(Length::Fill),
            button(text("Load…"))
                .style(button::secondary)
                .on_press(Message::PickFile(FilePurpose::HeadphoneEq)),
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .into(),
    };
    section("Headphone correction", body)
}

// ---------------------------------------------------------------- dynamic

fn dynamic(app: &App) -> Element<'_, Message> {
    let tabs = PresetKind::ALL.iter().fold(row![].spacing(6), |r, k| {
        let label = if app.active_preset == Some(*k) {
            format!("{} ● in use", k.label())
        } else {
            k.label().to_owned()
        };
        r.push(
            button(text(label))
                .style(if *k == app.dyn_tab {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press(Message::DynTab(*k)),
        )
    });
    let preset = app.settings.dynamic_preset(app.dyn_tab);
    let in_use = app.active_preset == Some(app.dyn_tab);
    let intensity = Spec {
        label: "Intensity",
        min: 0.0,
        max: 1.0,
        step: 0.01,
        unit: "%",
        scale: 100.0,
        help: "How strongly the dynamic EQ preset acts.",
    };
    let speed = Spec {
        label: "Change speed",
        min: 0.0,
        max: 1.0,
        step: 0.01,
        unit: "%",
        scale: 100.0,
        help: "How quickly the dynamic EQ reacts. Slower reacts to sound that lasts, not to short, sharp sounds.",
    };
    let mut bands = column![].spacing(8);
    for (i, b) in preset.bands.iter().enumerate() {
        let live = if in_use {
            app.status
                .dyn_gain_db
                .get(i)
                .map_or(String::new(), |g| format!("now {g:+.1} dB"))
        } else {
            String::new()
        };
        let dirs = vec![
            DirectionChoice(DynamicDirection::BoostBelow),
            DirectionChoice(DynamicDirection::CutAbove),
        ];
        let small = |label: &'static str,
                     range: std::ops::RangeInclusive<f32>,
                     v: f32,
                     step: f32,
                     f: DynField,
                     fmt: String| {
            explained(
                row![
                    text(label).width(70).size(13),
                    slider(
                        range.clone(),
                        v.clamp(*range.start(), *range.end()),
                        move |x| Message::DynValue(i, f, x)
                    )
                    .step(step),
                    text(fmt).width(70).size(13),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                label,
                "",
            )
        };
        bands = bands.push(
            container(
                column![
                    row![
                        checkbox(b.enabled).on_toggle(move |e| Message::DynEnabled(i, e)),
                        pick_list(dirs, Some(DirectionChoice(b.direction)), move |d| {
                            Message::DynDirection(i, d.0)
                        }),
                        text(live).width(Length::Fill),
                        button(text("Remove"))
                            .style(button::text)
                            .on_press(Message::DynRemove(i)),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                    row![
                        small(
                            "Freq",
                            0.0..=1000.0,
                            fields::freq_to_pos(b.freq_hz),
                            1.0,
                            DynField::Freq,
                            format!("{:.0} Hz", b.freq_hz)
                        ),
                        small(
                            "Q",
                            0.1..=10.0,
                            b.q,
                            0.01,
                            DynField::Q,
                            format!("{:.2}", b.q)
                        ),
                    ]
                    .spacing(16),
                    row![
                        small(
                            "Threshold",
                            -80.0..=0.0,
                            b.threshold_db,
                            0.5,
                            DynField::Threshold,
                            format!("{:.1} dB", b.threshold_db)
                        ),
                        small(
                            "Ratio",
                            1.0..=20.0,
                            b.ratio,
                            0.1,
                            DynField::Ratio,
                            format!("{:.1}:1", b.ratio)
                        ),
                    ]
                    .spacing(16),
                    row![
                        small(
                            "Attack",
                            0.1..=500.0,
                            b.attack_ms,
                            0.1,
                            DynField::Attack,
                            format!("{:.1} ms", b.attack_ms)
                        ),
                        small(
                            "Release",
                            1.0..=5000.0,
                            b.release_ms,
                            1.0,
                            DynField::Release,
                            format!("{:.0} ms", b.release_ms)
                        ),
                        small(
                            "Max",
                            0.0..=18.0,
                            b.max_db,
                            0.1,
                            DynField::Max,
                            format!("{:.1} dB", b.max_db)
                        ),
                    ]
                    .spacing(16),
                ]
                .spacing(6),
            )
            .padding(10)
            .style(container::bordered_box),
        );
    }
    let manual: Element<'_, Message> = if app.settings.auto.enabled {
        text("Auto mode chooses the preset from the app that is playing (see Auto mode).")
            .size(13)
            .into()
    } else {
        let options: Vec<PresetChoice> = std::iter::once(PresetChoice(None))
            .chain(PresetKind::ALL.iter().map(|k| PresetChoice(Some(*k))))
            .collect();
        row![
            text("Preset in use").width(LABEL_WIDTH),
            pick_list(
                options,
                Some(PresetChoice(app.settings.manual_preset)),
                |p| Message::ManualPreset(p.0)
            ),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
    };
    column![
        title("Dynamic presets"),
        section("Preset", column![tabs, manual].spacing(10)),
        section(
            "Settings",
            column![
                slider_row_reset(
                    intensity,
                    preset.intensity,
                    eq::DynamicPreset::default_for(app.dyn_tab).intensity,
                    Message::DynIntensity
                ),
                slider_row_reset(
                    speed,
                    preset.change_speed,
                    eq::DynamicPreset::default_for(app.dyn_tab).change_speed,
                    Message::DynSpeed
                ),
                text(format!(
                    "Reacts to sound lasting about {:.0} ms or more.",
                    eq::detect_window_ms(preset.change_speed)
                ))
                .size(12),
                bands,
                row![
                    button(text("Add band"))
                        .style(button::secondary)
                        .on_press(Message::DynAdd),
                    button(text(format!("Reset {} to default", app.dyn_tab.label())))
                        .style(button::secondary)
                        .on_press(Message::DynReset),
                    button(text("Reset all presets"))
                        .style(button::secondary)
                        .on_press(Message::DynResetAll),
                    button(text("Export…"))
                        .style(button::secondary)
                        .on_press(Message::PickFile(FilePurpose::ExportDynamic)),
                ]
                .spacing(10),
            ]
            .spacing(10),
        ),
    ]
    .spacing(18)
    .into()
}

// ---------------------------------------------------------------- auto mode

fn category_buttons<'a>(app_id: String) -> Element<'a, Message> {
    [
        Category::Music,
        Category::Game,
        Category::Movie,
        Category::Ignore,
    ]
    .into_iter()
    .fold(row![].spacing(4), |r, c| {
        r.push(
            button(text(c.label()).size(12))
                .style(button::secondary)
                .on_press(Message::AddOverride(app_id.clone(), c)),
        )
    })
    .into()
}

fn auto_mode(app: &App) -> Element<'_, Message> {
    let a = &app.settings.auto;
    let status = match (&app.decision, a.enabled) {
        (_, false) => "Auto mode is off — the manual preset is used.".to_owned(),
        (Some(d), true) => format!(
            "Now: {} — chosen by {}",
            d.preset.map_or("Dynamic EQ off", |k| k.label()),
            d.app.clone().unwrap_or_default()
        ),
        (None, true) => "Waiting for an app to play.".to_owned(),
    };
    let mut priority = column![].spacing(6);
    for (i, k) in a.priority.iter().enumerate() {
        let mut r = row![text(format!("{}. {}", i + 1, k.label())).width(160)].spacing(8);
        if i > 0 {
            r = r.push(
                button(text("Move up"))
                    .style(button::secondary)
                    .on_press(Message::PriorityUp(i)),
            );
        }
        priority = priority.push(r.align_y(Alignment::Center));
    }
    let fallbacks: Vec<FallbackChoice> = [
        Fallback::Music,
        Fallback::Game,
        Fallback::Movie,
        Fallback::Off,
    ]
    .into_iter()
    .map(FallbackChoice)
    .collect();

    let mut playing = column![].spacing(6);
    if app.playing.is_empty() {
        playing = playing.push(text("No apps are playing to Open Surround.").size(13));
    }
    for p in &app.playing {
        let (cat, _) = automode::classify(a, &app.known, automode::Os::current(), p);
        let label = format!(
            "{} ({}){} — {}",
            p.display_name,
            p.id,
            if p.active { "" } else { " · paused" },
            cat.map_or("unknown → fallback", Category::label)
        );
        playing = playing.push(
            row![
                text(label).width(Length::Fill).size(13),
                category_buttons(p.id.clone())
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    }

    let mut overrides = column![].spacing(6);
    for (i, o) in a.overrides.iter().enumerate() {
        overrides = overrides.push(
            row![
                text(format!("{} → {}", o.app, o.category.label())).width(Length::Fill),
                button(text("Remove"))
                    .style(button::text)
                    .on_press(Message::RemoveOverride(i)),
            ]
            .align_y(Alignment::Center),
        );
    }
    overrides = overrides.push(
        row![
            text_input(
                "App (e.g. spotify.exe, com.spotify.client, spotify)",
                &app.override_input
            )
            .on_input(Message::OverrideInput),
            category_buttons(app.override_input.clone()),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    );

    column![
        title("Auto mode"),
        section(
            "Status",
            column![
                toggler(a.enabled)
                    .label("Pick the preset from the app that is playing")
                    .on_toggle(Message::AutoEnabled),
                text(status).size(14),
                text(format!(
                    "{} apps in the built-in list.",
                    app.known.apps.len()
                ))
                .size(12),
            ]
            .spacing(10),
        ),
        section("Priority when several apps play", priority),
        section(
            "Apps the list doesn't know",
            row![
                text("Use").width(LABEL_WIDTH),
                pick_list(fallbacks, Some(FallbackChoice(a.fallback)), |f| {
                    Message::Fallback(f.0)
                }),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        ),
        section("Playing now", playing),
        section("Your overrides", overrides),
    ]
    .spacing(18)
    .into()
}

// ---------------------------------------------------------------- device

/// How hard the audio thread is working, and whether the output device
/// ever ran out: the first thing to look at when sound crackles.
fn load_text(running: bool, load: f32, underruns: u64) -> String {
    if !running {
        return String::new();
    }
    let pct = (load * 100.0).round();
    let how = if load < 0.5 {
        "fine"
    } else if load < 0.9 {
        "busy"
    } else {
        "falling behind (sound will crackle)"
    };
    format!(
        "Processing load {pct:.0} % of real time at worst lately ({how}) · output ran out {underruns} times"
    )
}

fn device(app: &App) -> Element<'_, Message> {
    let s = &app.status;
    let g = &app.settings.global;
    let state = if s.running {
        format!(
            "{} · {} Hz · latency {:.1} ms · dropouts {} · drift corrections {}",
            s.backend, s.sample_rate, s.latency_ms, s.xruns, s.drift_adjustments
        )
    } else {
        s.error
            .clone()
            .unwrap_or_else(|| "Audio is not running.".into())
    };
    let current_out = app
        .outputs
        .iter()
        .find(|o| o.id == app.settings.output_device)
        .cloned();
    let modes: Vec<ModeChoice> = [
        OutputMode::Headphones,
        OutputMode::StereoSpeakers,
        OutputMode::SurroundSpeakers,
    ]
    .into_iter()
    .map(ModeChoice)
    .collect();
    let latencies = vec![
        LatencyChoice(LatencyMode::LowLatency),
        LatencyChoice(LatencyMode::Quality),
    ];
    let mut hrtfs = vec![
        HrtfChoice(HrtfSetting::Small),
        HrtfChoice(HrtfSetting::Medium),
        HrtfChoice(HrtfSetting::Large),
    ];
    if let HrtfSetting::Sofa(_) = &app.settings.hrtf {
        hrtfs.push(HrtfChoice(app.settings.hrtf.clone()));
    }
    let labeled =
        |label: &'static str, w: Element<'static, Message>| -> Element<'static, Message> {
            row![text(label).width(LABEL_WIDTH), w]
                .spacing(12)
                .align_y(Alignment::Center)
                .into()
        };
    let mut output = column![
        row![
            text("Output device").width(LABEL_WIDTH),
            pick_list(app.outputs.clone(), current_out, Message::Output),
            button(text("Refresh"))
                .style(button::text)
                .on_press(Message::RefreshOutputs),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
        labeled(
            "Output mode",
            pick_list(modes, Some(ModeChoice(g.output_mode)), |m| {
                Message::OutputMode(m.0)
            })
            .into()
        ),
    ]
    .spacing(10);
    if g.output_mode == OutputMode::SurroundSpeakers {
        let layouts: Vec<String> = SPEAKER_LAYOUTS.iter().map(|s| (*s).to_owned()).collect();
        output = output.push(labeled(
            "Speaker layout",
            pick_list(
                layouts,
                Some(app.settings.speaker_layout.clone()),
                Message::SpeakerLayout,
            )
            .into(),
        ));
        output = output.push(
            checkbox(g.virtualize_missing)
                .label("Virtualize speakers you don't have")
                .on_toggle(Message::VirtualizeMissing),
        );
    }
    output = output.push(labeled(
        "Latency",
        pick_list(latencies, Some(LatencyChoice(app.settings.latency)), |l| {
            Message::Latency(l.0)
        })
        .into(),
    ));
    output = output.push(
        row![
            text("HRTF").width(LABEL_WIDTH),
            pick_list(hrtfs, Some(HrtfChoice(app.settings.hrtf.clone())), |h| {
                Message::Hrtf(h.0)
            }),
            button(text("Load SOFA…"))
                .style(button::secondary)
                .on_press(Message::PickFile(FilePurpose::Sofa)),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    );

    // Capabilities follow what the virtual device carries right now.
    let vd = &app.virtual_device;
    let max_channels = usize::from(if vd.found { vd.channels } else { 0 });
    let mut caps = column![
        text(if vd.found {
            format!(
                "{}: {} channels now ({}), 44.1–96 kHz",
                vd.name,
                vd.channels,
                channels_label(vd.channels)
            )
        } else {
            "No virtual device yet — see the setup steps below.".to_owned()
        })
        .size(13)
    ]
    .spacing(4);
    let mut grid = row![].spacing(10);
    for l in Layout::ALL {
        let ok = l.channel_count() as usize <= max_channels;
        grid = grid.push(text(format!("{} {}", if ok { "✓" } else { "✗" }, l.name())).size(13));
    }
    caps = caps.push(grid);
    if vd.found && usize::from(vd.channels) < 12 {
        caps = caps.push(
            text(format!(
                "Layouts above {} reach Open Surround as their nearest smaller layout.{}",
                channels_label(vd.channels),
                if vd.channels < vd.max_channels {
                    format!(
                        " This device can be set to {} channels ({}) in the sound settings.",
                        vd.max_channels,
                        channels_label(vd.max_channels)
                    )
                } else {
                    String::new()
                }
            ))
            .size(13),
        );
    }

    let mut col: Column<'_, Message> = column![
        title("Device"),
        section(
            "Status",
            column![
                text(state).size(13),
                text(load_text(s.running, s.load, s.device_underruns)).size(13),
                button(text("Restart audio"))
                    .style(button::secondary)
                    .on_press(Message::RestartAudio)
            ]
            .spacing(10)
        ),
        section("Output", output),
        virtual_device_section(app),
        section("Capabilities", caps),
    ]
    .spacing(18);
    if crate::platform::upmix::supported() {
        col = col.push(section(
            "Linux sound server",
            column![
                toggler(app.settings.prevent_system_upmix)
                    .label("Prevent system upmix (keeps stereo apps stereo so layouts are detected correctly)")
                    .on_toggle(Message::PreventUpmix),
                text(if app.upmix_prevented {
                    "Upmix prevention is installed."
                } else {
                    "Upmix prevention is not installed."
                })
                .size(13),
                button(text("Make Open Surround the default output"))
                    .style(button::secondary)
                    .on_press(Message::MakeDefaultOutput),
            ]
            .spacing(10),
        ));
    }
    col.into()
}

fn channels_label(ch: u16) -> &'static str {
    match ch {
        0 | 1 => "mono",
        2 | 3 => "stereo",
        4 | 5 => "quad",
        6 | 7 => "5.1",
        8..=11 => "7.1",
        _ => "7.1.4",
    }
}

fn steps<'a>(items: &[&'a str]) -> Element<'a, Message> {
    let mut c = column![].spacing(4);
    for (i, t) in items.iter().enumerate() {
        c = c.push(text(format!("{}. {t}", i + 1)).size(13));
    }
    c.into()
}

/// How apps reach Open Surround on this OS, and how to set it up.
fn virtual_device_section(app: &App) -> Element<'_, Message> {
    let vd = &app.virtual_device;
    let status = |found: bool, ok: String, missing: String| {
        text(if found { ok } else { missing })
            .size(14)
            .color(if found {
                Color::from_rgb8(0x7c, 0xd6, 0x9b)
            } else {
                Color::from_rgb8(0xf0, 0xa0, 0x60)
            })
    };
    match app.os {
        Os::Linux => section(
            "Virtual device",
            column![
                status(
                    true,
                    "\"Open Surround\" output device (12 channels) is created while the app runs.".into(),
                    String::new()
                ),
                text("Choose it as the output in your system sound settings, or use the button below.").size(13),
            ]
            .spacing(8),
        ),
        Os::MacOs => section(
            "Virtual device",
            column![
                status(
                    vd.found,
                    "Open Surround driver installed (12 channels).".into(),
                    "The Open Surround driver isn't installed. Run the installer again, then restart the Mac.".into()
                ),
                steps(&[
                    "In System Settings → Sound, choose Open Surround as the output.",
                    "For surround from games and movies: Audio MIDI Setup → Open Surround → Configure Speakers → choose 5.1, 7.1 or 7.1.4.",
                    "Pick your headphones or speakers as Open Surround's output device above.",
                ]),
                button(text("Open Audio MIDI Setup"))
                    .style(button::secondary)
                    .on_press(Message::OpenSoundSettings),
            ]
            .spacing(10),
        ),
        Os::Windows => {
            let modes: Vec<WinModeChoice> = [
                WindowsMode::Standard,
                WindowsMode::Direct,
                WindowsMode::AdvancedDriver,
                WindowsMode::AdvancedScream,
            ]
            .into_iter()
            .map(WinModeChoice)
            .collect();
            let mut c = column![
                row![
                    text("Mode").width(LABEL_WIDTH),
                    pick_list(modes, Some(WinModeChoice(app.settings.windows_mode)), |m| {
                        Message::WindowsMode(m.0)
                    }),
                ]
                .spacing(12)
                .align_y(Alignment::Center)
            ]
            .spacing(10);
            match app.settings.windows_mode {
                WindowsMode::Standard => {
                    let current = vd.found.then(|| vd.name.clone());
                    c = c.push(
                        row![
                            text("Virtual cable").width(LABEL_WIDTH),
                            pick_list(app.cables.clone(), current, Message::CaptureDevice)
                                .placeholder("No cable found"),
                            button(text("Refresh"))
                                .style(button::text)
                                .on_press(Message::RefreshOutputs),
                        ]
                        .spacing(12)
                        .align_y(Alignment::Center),
                    );
                    let stereo_only = vd.found && vd.channels <= 2;
                    c = c.push(status(
                        vd.found && !stereo_only,
                        match &vd.product {
                            Some(p) => format!(
                                "Using {} — set to {} channels; supports up to {} ({}).",
                                p,
                                vd.channels,
                                vd.max_channels,
                                channels_label(vd.max_channels)
                            ),
                            None => format!("Using \"{}\" — {} channels.", vd.name, vd.channels),
                        },
                        if stereo_only {
                            format!(
                                "\"{}\" is set to stereo. Set it to 7.1 (step 3) to get surround from games and movies.",
                                vd.name
                            )
                        } else {
                            "No virtual cable found yet.".into()
                        },
                    ));
                    c = c.push(steps(&[
                        "Install a virtual cable. VB-Audio Virtual Cable is free: vb-audio.com/Cable",
                        "Open Sound settings, and on the Playback tab make \"CABLE Input\" the default device.",
                        "Select it, click Configure, and choose 7.1 (or 5.1) so games can send surround.",
                        "Pick your headphones or speakers as Open Surround's output device above.",
                    ]));
                    c = c.push(
                        button(text("Open Sound settings"))
                            .style(button::secondary)
                            .on_press(Message::OpenSoundSettings),
                    );
                }
                WindowsMode::Direct => {
                    c = c.push(text("Processes audio right on your headphones or speakers inside Windows — no cable needed. Turning it on needs administrator rights and briefly restarts Windows audio. Surround input is limited to what the device is set to (headphones are usually stereo; speakers can be set to 5.1 or 7.1).").size(13));
                    if app.direct_endpoints.is_empty() {
                        c = c.push(status(false, String::new(), "No playback devices found.".into()));
                    }
                    for e in &app.direct_endpoints {
                        let label = if e.attached { "Turn off" } else { "Turn on" };
                        c = c.push(
                            row![
                                text(if e.attached { "●" } else { "○" }).size(14),
                                text(e.name.as_str()).size(14).width(Length::Fill),
                                button(text(label))
                                    .style(if e.attached { button::secondary } else { button::primary })
                                    .on_press_maybe((!app.direct_busy).then(|| {
                                        Message::DirectSet(e.id.clone(), !e.attached)
                                    })),
                            ]
                            .spacing(10)
                            .align_y(Alignment::Center),
                        );
                    }
                }
                WindowsMode::AdvancedScream => {
                    c = c.push(text("Scream is a free virtual sound card (up to 7.1) that sends what Windows plays to it over the local network. Open Surround receives it on this PC. Windows only loads the Scream driver with test signing turned on, which shows a \"Test Mode\" watermark and can conflict with anti-cheat software.").size(13));
                    c = c.push(status(
                        app.status.running && app.status.error.is_none(),
                        format!("Receiving {}.", vd.name),
                        format!("Listening for {}…", vd.name),
                    ));
                    c = c.push(steps(&[
                        "Open an administrator Command Prompt and run: bcdedit /set testsigning on — then restart.",
                        "Download Scream from github.com/duncanthrax/scream/releases and install its driver (Install-x64.bat, or pnputil on Windows 11).",
                        "In Sound settings make \"Speakers (Scream (WDM))\" the default device; Configure → 7.1 or 5.1.",
                        "Allow Open Surround through the firewall (UDP port 4010) if Windows asks.",
                    ]));
                    c = c.push(
                        button(text("Open Sound settings"))
                            .style(button::secondary)
                            .on_press(Message::OpenSoundSettings),
                    );
                }
                WindowsMode::AdvancedDriver => {
                    c = c.push(text("A 12-channel (7.1.4) Open Surround playback device. It is test-signed: Windows only loads it with Secure Boot off and test signing on, which shows a \"Test Mode\" watermark and can conflict with anti-cheat software. Standard mode avoids this.").size(13));
                    c = c.push(status(
                        vd.found,
                        format!("Using \"{}\" — {} channels.", vd.name, vd.channels),
                        "The driver isn't installed yet.".into(),
                    ));
                    c = c.push(steps(&[
                        "Click Install driver and allow the administrator prompt. The first time, it turns on test signing and asks you to restart.",
                        "After restarting, click Install driver again.",
                        "In Sound settings make \"Open Surround (Advanced)\" the default device.",
                    ]));
                    c = c.push(
                        row![
                            button(text(if app.direct_busy { "Working…" } else { "Install driver" }))
                                .style(button::primary)
                                .on_press_maybe((!app.direct_busy).then_some(Message::DriverInstall)),
                            button(text("Open Sound settings"))
                                .style(button::secondary)
                                .on_press(Message::OpenSoundSettings),
                        ]
                        .spacing(10),
                    );
                }
            }
            section("Virtual device", c)
        }
    }
}

// ---------------------------------------------------------------- settings

/// Settings → Updates: this version, the newest, its notes, and the button.
fn updates(app: &App) -> Element<'_, Message> {
    use crate::UpdateState as S;
    let u = &app.update;
    let mut col = column![
        text(format!("This version: {}", crate::update::current_label())),
        text(format!("Installed as: {}", u.kind.describe())).size(13),
    ]
    .spacing(8);
    if let Some(m) = &u.newest {
        let when = if m.published.is_empty() {
            String::new()
        } else {
            format!(
                ", published {}",
                m.published.get(..10).unwrap_or(&m.published)
            )
        };
        col = col.push(text(format!("Newest version: {}{when}", m.label())));
    }
    let busy = matches!(
        u.state,
        S::Checking | S::Downloading | S::Installing | S::Restarting
    );
    let status: Option<String> = match &u.state {
        S::Idle => None,
        S::Checking => Some("Looking for a new version…".into()),
        S::UpToDate => Some("You have the newest version.".into()),
        S::Available => Some("A new version is ready to install. The sound keeps playing while it installs; then the new version takes over.".into()),
        S::Downloading => {
            let done = u.done.load(std::sync::atomic::Ordering::Relaxed);
            Some(format!(
                "Downloading… {:.1} of {:.1} MB",
                done as f64 / 1e6,
                u.total as f64 / 1e6
            ))
        }
        S::Installing => Some(if cfg!(windows) || cfg!(target_os = "macos") {
            "Installing… (approve the permission prompt if one appears)".into()
        } else {
            "Installing… (enter your password if asked)".into()
        }),
        S::Restarting => Some("Switching to the new version…".into()),
        S::Failed(e) => Some(format!("Update failed: {e}")),
    };
    if let Some(s) = status {
        let t = text(s).size(13);
        col = col.push(if matches!(u.state, S::Failed(_)) {
            t.style(text::danger)
        } else {
            t
        });
    }
    if u.state == S::Downloading && u.total > 0 {
        let done = u.done.load(std::sync::atomic::Ordering::Relaxed);
        col = col.push(progress_bar(0.0..=1.0, done as f32 / u.total as f32).girth(8));
    }

    let mut buttons = row![].spacing(10);
    let available = u.state == S::Available
        || (matches!(u.state, S::Failed(_))
            && u.newest
                .as_ref()
                .is_some_and(crate::update::Manifest::is_newer));
    if available {
        if let Some(cmd) = u.kind.manual_command() {
            col = col.push(text("Update by rebuilding the package:").size(13));
            col = col.push(
                container(text(cmd).size(12).font(iced::Font::MONOSPACE))
                    .padding(8)
                    .style(container::bordered_box),
            );
            buttons = buttons.push(
                button(text("Copy command"))
                    .style(button::secondary)
                    .on_press(Message::UpdateCopyCommand),
            );
        } else if u
            .newest
            .as_ref()
            .is_some_and(|m| u.kind.pick(&m.files).is_some())
        {
            buttons = buttons.push(
                button(text("Update now"))
                    .style(button::success)
                    .on_press(Message::UpdateStart),
            );
        } else {
            col = col.push(
                text("This release has no installer for this kind of install: download it from the release page.").size(13),
            );
        }
    }
    let check = button(text("Check now")).style(button::secondary);
    buttons = buttons.push(if busy {
        check
    } else {
        check.on_press(Message::UpdateCheck { manual: true })
    });
    buttons = buttons.push(
        button(text("Release page"))
            .style(button::text)
            .on_press(Message::UpdateOpenPage),
    );
    col = col.push(buttons);

    if let Some(notes) = u
        .newest
        .as_ref()
        .filter(|m| m.is_newer())
        .map(crate::update::Manifest::notes_since_current)
        .filter(|n| !n.is_empty())
    {
        col = col.push(text("What's new").size(15));
        col = col.push(
            container(scrollable(text(notes).size(13)).height(Length::Shrink))
                .max_height(260)
                .padding(8)
                .width(Length::Fill)
                .style(container::bordered_box),
        );
    }
    col = col.push(
        toggler(app.settings.check_for_updates)
            .label("Check for updates automatically (nothing installs without you)")
            .on_toggle(Message::UpdateAuto),
    );
    section("Updates", col)
}

fn settings(app: &App) -> Element<'_, Message> {
    column![
        title("Settings"),
        section(
            "Startup",
            toggler(app.settings.start_at_login).label("Start Open Surround at login").on_toggle(Message::StartAtLogin),
        ),
        section(
            "Presets",
            row![
                button(text("Import preset…"))
                    .style(button::secondary)
                    .on_press(Message::PickFile(FilePurpose::ImportPreset)),
                button(text("Export all settings…"))
                    .style(button::secondary)
                    .on_press(Message::PickFile(FilePurpose::ExportBundle)),
                button(text("Reset everything")).style(button::danger).on_press(Message::ResetAll),
            ]
            .spacing(10),
        ),
        updates(app),
        section(
            "About",
            column![
                text(format!("{APP_NAME} {}", crate::update::current_label())),
                text("Free software under the GNU Affero General Public License v3.0. It comes with absolutely no warranty.").size(13),
                text("Open Surround is not Dolby Atmos and does not decode Dolby or DTS bitstreams.").size(13),
                text("Third-party components and their licenses are listed in THIRD_PARTY_NOTICES.md.").size(13),
            ]
            .spacing(6),
        ),
        button(text("Quit Open Surround")).style(button::danger).on_press(Message::Quit),
    ]
    .spacing(18)
    .into()
}
