// SPDX-License-Identifier: AGPL-3.0-only
//! Open Surround GUI (iced, Elm architecture). Plan section 11.
//!
//! The view is a pure function of [`App`] state so it can be snapshot-tested
//! headlessly (`crates/app/tests/snapshots.rs`).

use iced::widget::{button, column, container, row, rule, space, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Theme};
use layout_detect::Layout;

/// App ID used on every platform (plan section 2). Never change after release.
pub const APP_ID: &str = "org.bennas.opensurround";
pub const APP_NAME: &str = "Open Surround";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    #[default]
    Home,
    Surround,
    Eq,
    Dynamic,
    AutoMode,
    Device,
    Settings,
}

impl Screen {
    pub const ALL: [Screen; 7] = [
        Screen::Home,
        Screen::Surround,
        Screen::Eq,
        Screen::Dynamic,
        Screen::AutoMode,
        Screen::Device,
        Screen::Settings,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Screen::Home => "Home",
            Screen::Surround => "Surround",
            Screen::Eq => "EQ",
            Screen::Dynamic => "Dynamic presets",
            Screen::AutoMode => "Auto mode",
            Screen::Device => "Device",
            Screen::Settings => "Settings",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputMode {
    #[default]
    Headphones,
    StereoSpeakers,
    SurroundSpeakers,
}

impl OutputMode {
    /// Short name for cards and badges.
    pub const fn short_label(self) -> &'static str {
        match self {
            OutputMode::Headphones => "Headphones",
            OutputMode::StereoSpeakers => "Stereo speakers",
            OutputMode::SurroundSpeakers => "Surround speakers",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            OutputMode::Headphones => "Headphones (binaural)",
            OutputMode::StereoSpeakers => "Stereo speakers",
            OutputMode::SurroundSpeakers => "Surround speakers",
        }
    }
}

/// What the audio engine last reported. Filled by the engine in later
/// milestones; settable directly for tests and previews.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EngineStatus {
    pub device_connected: bool,
    pub layout: Option<Layout>,
    pub mono: bool,
    pub nonstandard: bool,
}

#[derive(Debug, Clone, Default)]
pub struct App {
    pub screen: Screen,
    pub output_mode: OutputMode,
    pub status: EngineStatus,
    pub nonstandard_dismissed: bool,
    pub stopped_until_format_change: bool,
}

#[derive(Debug, Clone)]
pub enum Message {
    Navigate(Screen),
    DismissNonstandard,
    StopUntilFormatChanges,
}

impl App {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(&mut self, message: Message) {
        match message {
            Message::Navigate(screen) => self.screen = screen,
            Message::DismissNonstandard => self.nonstandard_dismissed = true,
            Message::StopUntilFormatChanges => {
                self.stopped_until_format_change = true;
                self.nonstandard_dismissed = true;
            }
        }
    }

    pub fn theme(&self) -> Theme {
        Theme::Dark
    }

    pub fn view(&self) -> Element<'_, Message> {
        let nav = Screen::ALL.iter().fold(
            column![text(APP_NAME).size(22), space().height(16)].spacing(6),
            |col, &screen| {
                let style = if screen == self.screen {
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

        let sidebar = container(nav.width(180)).padding(16).height(Length::Fill);

        let mut main = column![].spacing(16).padding(24).width(Length::Fill);
        if let Some(banner) = self.banner() {
            main = main.push(banner);
        }
        main = main.push(match self.screen {
            Screen::Home => self.home(),
            other => placeholder(other),
        });

        row![sidebar, rule::vertical(1), main]
            .height(Length::Fill)
            .into()
    }

    fn banner(&self) -> Option<Element<'_, Message>> {
        if self.status.mono {
            return Some(banner(
                Color::from_rgb8(0x8b, 0x1e, 0x1e),
                column![
                    text("Mono audio isn't supported.").size(16),
                    text(
                        "Play stereo or multichannel content. Audio is passing through unprocessed."
                    )
                    .size(13),
                ]
                .spacing(4)
                .into(),
            ));
        }
        if self.status.nonstandard && !self.nonstandard_dismissed {
            let layout = self.status.layout.map_or("—", Layout::name);
            return Some(banner(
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
        None
    }

    fn home(&self) -> Element<'_, Message> {
        let device = if self.status.device_connected {
            "Connected"
        } else {
            "Not connected"
        };
        let layout = self.status.layout.map_or("No audio", Layout::name);
        column![
            text("Home").size(28),
            row![
                card("Device", device),
                card("Detected layout", layout),
                card("Output", self.output_mode.short_label()),
                card("Auto mode", "Off"),
            ]
            .spacing(16),
        ]
        .spacing(20)
        .into()
    }
}

fn card<'a>(title: &'a str, value: &'a str) -> Element<'a, Message> {
    container(column![text(title).size(13), text(value).size(20)].spacing(6))
        .padding(16)
        .width(Length::Fill)
        .style(container::rounded_box)
        .into()
}

fn banner<'a>(color: Color, content: Element<'a, Message>) -> Element<'a, Message> {
    container(content)
        .padding(14)
        .width(Length::Fill)
        .style(move |_theme: &Theme| container::Style {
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

fn placeholder<'a>(screen: Screen) -> Element<'a, Message> {
    column![
        text(screen.label()).size(28),
        text("This screen is built in a later milestone (see docs/PLAN.md).").size(14),
    ]
    .spacing(12)
    .into()
}
