// SPDX-License-Identifier: AGPL-3.0-only
//! An app's info view: fills the window and shows, live, what each part
//! of Open Surround does to that app's sound.

use iced::widget::canvas::{self, Frame, Path, Stroke};
use iced::widget::{button, column, container, progress_bar, row, scrollable, space, text};
use iced::{Alignment, Color, Element, Length, Point, Rectangle, Renderer, Size, Theme, mouse};
use layout_detect::Channel;
use renderers::OutputMode;
use renderers::speakers::{SLOT_CHANNELS, SLOTS};

use super::{meter, section};
use crate::spectrum;
use crate::{App, Message};

/// The sound as it would be without the dynamic EQ.
const NORMAL: Color = Color::from_rgb(0.26, 0.62, 0.92);
/// Where the dynamic EQ is changing it.
const WORKING: Color = Color::from_rgb(0.98, 0.58, 0.18);
/// Below this difference (dB) a band counts as untouched.
const TOUCHED_DB: f32 = 0.5;

pub(super) fn view(app: &App, id: &str) -> Element<'static, Message> {
    let row = app.mixer_rows.iter().find(|r| r.id == id);
    let name = row.map_or_else(|| id.to_owned(), |r| r.name.clone());
    let s = &app.insight;
    let mix = app.settings.app_mix(id);
    let playing = row.is_some_and(|r| r.playing) && s.blocks > 0;

    let back = button(text("← Back to the mixer"))
        .style(button::secondary)
        .on_press(Message::AppInfo(None));
    let status = match row {
        Some(r) if r.playing => {
            let what = if r.mono {
                "mono".to_owned()
            } else {
                r.layout
                    .map_or_else(|| "sound".to_owned(), |l| l.name().to_owned())
            };
            format!("Playing {what} · profile {}", r.profile)
        }
        Some(_) => "Not playing right now".to_owned(),
        None => "Not seen since Open Surround started".to_owned(),
    };
    let header = row![
        column![text(name).size(26), text(status).size(13)].spacing(4),
        space().width(Length::Fill),
        back,
    ]
    .align_y(Alignment::Center);

    let mut body = column![header].spacing(18).padding(24).width(Length::Fill);
    if !playing {
        body = body.push(section(
            "Waiting for sound",
            text("Play something in this app to see what each part of Open Surround does to it."),
        ));
    }

    // What goes in and what comes out.
    let mut ins = column![text("What the app plays").size(15)].spacing(4);
    for ch in Channel::ALL {
        let level = s.in_peak[ch as usize];
        if level <= 1e-6 && !matches!(ch, Channel::FrontLeft | Channel::FrontRight) {
            continue;
        }
        ins = ins.push(bar(ch.short_name().to_owned(), level));
    }
    let mut outs = column![text("What it sends to your output").size(15)].spacing(4);
    let names = out_names(app.settings.global.output_mode, s.out_peak.len());
    for (n, level) in names.into_iter().zip(&s.out_peak) {
        outs = outs.push(bar(n, *level));
    }
    outs = outs.push(text(format!("App volume {:.0} %", mix.volume * 100.0)).size(12));
    if s.blocks > 0 {
        outs = outs.push(text(timing_text(s.speed, s.cuts)).size(12));
    }
    body = body.push(
        row![
            container(ins)
                .padding(16)
                .width(Length::FillPortion(1))
                .style(container::rounded_box),
            container(outs)
                .padding(16)
                .width(Length::FillPortion(1))
                .style(container::rounded_box),
        ]
        .spacing(14),
    );

    body = body.push(surround_section(app, id));
    body = body.push(dynamic_section(app));
    body = body.push(limiter_section(app));
    body = body.push(other_section(app, id));

    container(scrollable(body).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn bar(label: String, level: f32) -> Element<'static, Message> {
    row![
        text(label).width(44).size(13),
        progress_bar(0.0..=1.0, meter(level)).girth(8),
        text(db_text(level)).width(64).size(12),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

/// The app's clock against the output's, and pile-ups cut.
fn timing_text(speed: f32, cuts: u32) -> String {
    let pct = (speed - 1.0) * 100.0;
    let clock = if pct.abs() < 0.005 {
        "Its clock matches your output's".to_owned()
    } else {
        format!(
            "Its clock runs {:.2} % {} than your output's (followed smoothly)",
            pct.abs(),
            if pct > 0.0 { "faster" } else { "slower" }
        )
    };
    match cuts {
        0 => clock,
        1 => format!("{clock} · 1 pile-up cut"),
        n => format!("{clock} · {n} pile-ups cut"),
    }
}

fn db_text(level: f32) -> String {
    if level <= 1e-5 {
        "—".to_owned()
    } else {
        format!("{:.0} dB", 20.0 * level.log10())
    }
}

fn out_names(mode: OutputMode, n: usize) -> Vec<String> {
    match (mode, n) {
        (OutputMode::Headphones | OutputMode::StereoSpeakers, 2) => {
            vec!["L".into(), "R".into()]
        }
        _ => (1..=n).map(|i| i.to_string()).collect(),
    }
}

// ------------------------------------------------------------- surround

fn surround_section(app: &App, id: &str) -> Element<'static, Message> {
    let s = &app.insight;
    let mix = app.settings.app_mix(id);
    let heading = "Surround — where the sound goes";
    if s.passthrough || mix.passthrough {
        return section(
            heading,
            text("Pass-through: this app's sound goes to your output untouched."),
        );
    }
    if !s.surround {
        return section(
            heading,
            text(if mix.bypass.surround {
                "Surround is bypassed for this app: it plays as its own channels."
            } else {
                "Not running for this app right now (mono plays untouched, or no sound yet)."
            }),
        );
    }
    let change = s.surround_change();
    let words = if change < 0.08 {
        "Light: the sound stays close to how the app placed it."
    } else if change < 0.3 {
        "Moderate: some of the sound is spread around you."
    } else {
        "Strong: much of the sound is moved around and behind you."
    };
    let tin: f32 = s.slot_in.iter().sum::<f32>().max(1e-12);
    let tout: f32 = s.slot_out.iter().sum::<f32>().max(1e-12);
    let mut table = column![
        row![
            text("Speaker").width(90).size(12),
            text("From the app").width(110).size(12),
            text("After surround").width(110).size(12),
        ]
        .spacing(8)
    ]
    .spacing(2);
    for slot in 0..SLOTS {
        let (a, b) = (s.slot_in[slot] / tin, s.slot_out[slot] / tout);
        if a < 0.005 && b < 0.005 {
            continue;
        }
        table = table.push(
            row![
                text(slot_name(slot)).width(90).size(13),
                text(format!("{:.0} %", a * 100.0)).width(110).size(13),
                text(format!("{:.0} %", b * 100.0)).width(110).size(13),
            ]
            .spacing(8),
        );
    }
    let placed = if s.placed {
        "Placed at its screen: its sound is a stereo pair there."
    } else {
        ""
    };
    let field = canvas::Canvas::new(SurroundField {
        before: std::array::from_fn(|i| s.slot_in[i] / tin),
        after: std::array::from_fn(|i| s.slot_out[i] / tout),
    })
    .width(Length::Fixed(340.0))
    .height(Length::Fixed(300.0));
    section(
        heading,
        column![
            row![
                text("How much surround changes it").width(230),
                progress_bar(0.0..=1.0, change).girth(10),
                text(format!("{:.0} %", change * 100.0)).width(56),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            text(words).size(13),
            row![field, column![table, text(placed).size(12)].spacing(10)]
                .spacing(24)
                .align_y(Alignment::Center),
            legend(&[
                (
                    Color::from_rgba(1.0, 1.0, 1.0, 0.35),
                    "Ring: how the app placed it"
                ),
                (NORMAL, "Dot: where Open Surround plays it"),
            ]),
        ]
        .spacing(12),
    )
}

fn slot_name(slot: usize) -> &'static str {
    match SLOT_CHANNELS[slot] {
        Channel::FrontLeft => "Front left",
        Channel::FrontRight => "Front right",
        Channel::FrontCenter => "Centre",
        Channel::SideLeft => "Side left",
        Channel::SideRight => "Side right",
        Channel::BackLeft => "Back left",
        Channel::BackRight => "Back right",
        Channel::TopFrontLeft => "Top front left",
        Channel::TopFrontRight => "Top front right",
        Channel::TopBackLeft => "Top back left",
        Channel::TopBackRight => "Top back right",
        _ => "Other",
    }
}

/// Usual direction of each slot (degrees, 0 ahead, + right) and whether
/// it is overhead.
fn slot_angle(slot: usize) -> (f32, bool) {
    match SLOT_CHANNELS[slot] {
        Channel::FrontLeft => (-30.0, false),
        Channel::FrontRight => (30.0, false),
        Channel::FrontCenter => (0.0, false),
        Channel::SideLeft => (-95.0, false),
        Channel::SideRight => (95.0, false),
        Channel::BackLeft => (-145.0, false),
        Channel::BackRight => (145.0, false),
        Channel::TopFrontLeft => (-40.0, true),
        Channel::TopFrontRight => (40.0, true),
        Channel::TopBackLeft => (-140.0, true),
        Channel::TopBackRight => (140.0, true),
        _ => (0.0, false),
    }
}

/// The listener with the virtual speakers around: each speaker's ring
/// shows its share as the app sent it, the dot its share after surround.
struct SurroundField {
    before: [f32; SLOTS],
    after: [f32; SLOTS],
}

impl canvas::Program<Message> for SurroundField {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let palette = theme.extended_palette();
        let faint = palette.background.strong.color;
        let ink = palette.background.base.text;
        let c = Point::new(bounds.width / 2.0, bounds.height / 2.0);
        let radius = bounds.width.min(bounds.height) * 0.36;
        frame.stroke(
            &Path::circle(c, radius),
            Stroke::default().with_color(faint).with_width(1.0),
        );
        frame.stroke(
            &Path::circle(c, radius * 0.6),
            Stroke::default().with_color(faint).with_width(1.0),
        );
        // The listener, facing up.
        frame.fill(&Path::circle(c, 7.0), ink);
        frame.fill(
            &Path::new(|p| {
                p.move_to(Point::new(c.x - 5.0, c.y - 6.0));
                p.line_to(Point::new(c.x, c.y - 14.0));
                p.line_to(Point::new(c.x + 5.0, c.y - 6.0));
                p.close();
            }),
            ink,
        );
        for slot in 0..SLOTS {
            let (az, top) = slot_angle(slot);
            let r = if top { radius * 0.6 } else { radius };
            let a = az.to_radians();
            let at = Point::new(c.x + r * a.sin(), c.y - r * a.cos());
            let size = |share: f32| 4.0 + 26.0 * share.clamp(0.0, 1.0).sqrt();
            // Where it is: always a small marker.
            frame.fill(&Path::circle(at, 3.0), faint);
            if self.before[slot] > 0.002 {
                frame.stroke(
                    &Path::circle(at, size(self.before[slot])),
                    Stroke::default()
                        .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.45))
                        .with_width(2.0),
                );
            }
            if self.after[slot] > 0.002 {
                let mut col = NORMAL;
                col.a = 0.85;
                frame.fill(&Path::circle(at, size(self.after[slot])), col);
            }
            let name = SLOT_CHANNELS[slot].short_name();
            frame.fill_text(canvas::Text {
                content: name.to_owned(),
                position: Point::new(
                    at.x,
                    at.y + size(self.after[slot].max(self.before[slot])) + 9.0,
                ),
                color: ink,
                size: iced::Pixels(11.0),
                align_x: iced::widget::text::Alignment::Center,
                align_y: iced::alignment::Vertical::Center,
                ..canvas::Text::default()
            });
        }
        vec![frame.into_geometry()]
    }
}

// ----------------------------------------------------------- dynamic EQ

fn dynamic_section(app: &App) -> Element<'static, Message> {
    let s = &app.insight;
    let heading = "Dynamic EQ — what it changes, as it happens";
    let picture = canvas::Canvas::new(SpectrumView {
        before: app.spectrum_before.clone(),
        after: app.spectrum_after.clone(),
        bands: s.dynamic.clone(),
    })
    .width(Length::Fill)
    .height(Length::Fixed(260.0));
    let mut chips = row![].spacing(10);
    for (hz, db) in &s.dynamic {
        let what = if db.abs() < 0.1 {
            "resting".to_owned()
        } else if *db > 0.0 {
            format!("lifting {db:.1} dB")
        } else {
            format!("lowering {:.1} dB", -db)
        };
        let col = if db.abs() < 0.1 { NORMAL } else { WORKING };
        chips = chips.push(
            container(
                column![
                    text(freq_text(*hz)).size(13),
                    text(what).size(12).color(col)
                ]
                .spacing(2),
            )
            .padding(8)
            .style(container::rounded_box),
        );
    }
    let note = if s.passthrough {
        "Pass-through: the dynamic EQ isn't used for this app."
    } else if s.dynamic.is_empty() {
        "No dynamic EQ preset is running for this app (off, or bypassed). The picture shows its sound."
    } else {
        ""
    };
    let speed = app
        .info_settings
        .as_ref()
        .and_then(|st| app.active_preset.map(|k| st.dynamic_preset(k).change_speed))
        .map(|v| {
            format!(
                "Change speed {:.0} %: reacts to sound lasting about {:.0} ms or more.",
                v * 100.0,
                eq::detect_window_ms(v)
            )
        })
        .unwrap_or_default();
    section(
        heading,
        column![
            picture,
            legend(&[
                (NORMAL, "The sound without the dynamic EQ"),
                (WORKING, "Where the dynamic EQ is changing it"),
            ]),
            chips,
        ]
        .push((!note.is_empty()).then(|| text(note).size(12)))
        .push((!speed.is_empty()).then(|| text(speed).size(12)))
        .spacing(10),
    )
}

fn freq_text(hz: f32) -> String {
    if hz >= 1000.0 {
        format!("{:.1} kHz", hz / 1000.0)
    } else {
        format!("{hz:.0} Hz")
    }
}

/// Level per band: in the normal colour where the dynamic EQ leaves it, in
/// the working colour where it changes it, with the unchanged level drawn
/// faintly over it so you can see where it would be.
struct SpectrumView {
    before: Vec<f32>,
    after: Vec<f32>,
    bands: Vec<(f32, f32)>,
}

impl canvas::Program<Message> for SpectrumView {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let palette = theme.extended_palette();
        let faint = palette.background.strong.color;
        let ink = palette.background.base.text;
        let (w, h) = (bounds.width, bounds.height - 18.0);
        let y_of = |db: f32| {
            let t = ((db - spectrum::FLOOR_DB) / -spectrum::FLOOR_DB).clamp(0.0, 1.0);
            h * (1.0 - t)
        };
        // Level lines every 20 dB (labels drawn last, over the bars).
        let lines = [-20.0f32, -40.0, -60.0, -80.0];
        for db in lines {
            let y = y_of(db);
            frame.stroke(
                &Path::line(Point::new(0.0, y), Point::new(w, y)),
                Stroke::default().with_color(faint).with_width(1.0),
            );
        }
        let n = self.after.len().min(self.before.len());
        if n > 0 {
            let bw = w / n as f32;
            for i in 0..n {
                let (b, a) = (self.before[i], self.after[i]);
                let x = i as f32 * bw + 1.0;
                let touched = (a - b).abs() >= TOUCHED_DB;
                if touched {
                    // Faintly, where it would be without the dynamic EQ;
                    // the bar itself in the working colour over it.
                    let mut ghost = NORMAL;
                    ghost.a = 0.35;
                    let yb = y_of(b);
                    frame.fill_rectangle(Point::new(x, yb), Size::new(bw - 2.0, h - yb), ghost);
                    let top = y_of(a);
                    frame.fill_rectangle(Point::new(x, top), Size::new(bw - 2.0, h - top), WORKING);
                    frame.stroke(
                        &Path::line(Point::new(x, yb), Point::new(x + bw - 2.0, yb)),
                        Stroke::default().with_color(NORMAL).with_width(2.0),
                    );
                } else {
                    let top = y_of(a);
                    frame.fill_rectangle(Point::new(x, top), Size::new(bw - 2.0, h - top), NORMAL);
                }
            }
        }
        for db in lines {
            let y = y_of(db);
            let at = Point::new(w - 4.0, y - 2.0);
            frame.fill_rectangle(
                Point::new(w - 46.0, y - 15.0),
                Size::new(44.0, 14.0),
                palette.background.weak.color,
            );
            frame.fill_text(canvas::Text {
                content: format!("{db:.0} dB"),
                position: at,
                color: ink,
                size: iced::Pixels(11.0),
                align_x: iced::widget::text::Alignment::Right,
                align_y: iced::alignment::Vertical::Bottom,
                ..canvas::Text::default()
            });
        }
        // Each dynamic EQ band: a marker with what it is doing now.
        for (hz, db) in &self.bands {
            let x = spectrum::position(*hz) * w;
            let col = if db.abs() < 0.1 { faint } else { WORKING };
            frame.stroke(
                &Path::line(Point::new(x, 0.0), Point::new(x, h)),
                Stroke::default().with_color(col).with_width(1.5),
            );
            label(
                &mut frame,
                format!("{db:+.1} dB"),
                Point::new(x + 4.0, 4.0),
                col,
                false,
            );
        }
        // Frequency axis.
        for (hz, name) in [
            (50.0, "50"),
            (100.0, "100"),
            (200.0, "200"),
            (500.0, "500"),
            (1000.0, "1k"),
            (2000.0, "2k"),
            (5000.0, "5k"),
            (10_000.0, "10k"),
        ] {
            let x = spectrum::position(hz) * w;
            label(
                &mut frame,
                name.to_owned(),
                Point::new(x, h + 9.0),
                ink,
                true,
            );
        }
        vec![frame.into_geometry()]
    }
}

fn label(frame: &mut Frame, content: String, at: Point, color: Color, centre: bool) {
    frame.fill_text(canvas::Text {
        content,
        position: at,
        color,
        size: iced::Pixels(11.0),
        align_x: if centre {
            iced::widget::text::Alignment::Center
        } else {
            iced::widget::text::Alignment::Left
        },
        align_y: if centre {
            iced::alignment::Vertical::Center
        } else {
            iced::alignment::Vertical::Top
        },
        ..canvas::Text::default()
    });
}

fn legend(items: &[(Color, &'static str)]) -> Element<'static, Message> {
    let mut r = row![].spacing(18).align_y(Alignment::Center);
    for (c, name) in items {
        let c = *c;
        r = r.push(
            row![
                container(space().width(14).height(14)).style(move |_: &Theme| {
                    container::Style {
                        background: Some(c.into()),
                        border: iced::Border {
                            radius: 3.0.into(),
                            ..iced::Border::default()
                        },
                        ..container::Style::default()
                    }
                }),
                text(*name).size(12),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        );
    }
    r.into()
}

// ------------------------------------------------------- limiter, rest

fn limiter_section(app: &App) -> Element<'static, Message> {
    let s = &app.insight;
    let cut = (-s.limiter_db).max(0.0);
    let words = if s.passthrough {
        "Pass-through: not used for this app.".to_owned()
    } else if cut < 0.1 {
        "Resting: nothing is loud enough to need it.".to_owned()
    } else {
        format!("Turning peaks down by {cut:.1} dB so they don't clip.")
    };
    section(
        "Limiter — keeps peaks from clipping",
        column![
            row![
                text("Turned down").width(230),
                progress_bar(0.0..=12.0, cut.min(12.0)).girth(10),
                text(format!("{cut:.1} dB")).width(56),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            text(words).size(13),
        ]
        .spacing(8),
    )
}

fn other_section(app: &App, id: &str) -> Element<'static, Message> {
    let mix = app.settings.app_mix(id);
    let Some(st) = app.info_settings.as_ref() else {
        return section("Other settings for this app", text("Shown while it plays."));
    };
    let on_off = |on: bool| if on { "on" } else { "off" };
    let eq_bands = st
        .active_eq_slot
        .and_then(|i| st.eq_slots.get(i))
        .map_or(0, |e| e.eq.bands.iter().filter(|b| b.enabled).count());
    let lines = [
        format!(
            "Surround intensity {:.0} % · room {:.0} %",
            st.global.surround_intensity * 100.0,
            st.global.room_mix * 100.0
        ),
        format!(
            "Headphone correction {}",
            on_off(
                st.headphone_correction.is_some()
                    && st.global.output_mode == OutputMode::Headphones
            )
        ),
        if mix.bypass.eq {
            "Parametric EQ bypassed for this app".to_owned()
        } else {
            format!("Parametric EQ: {eq_bands} band(s) on")
        },
        format!("Output volume {:+.1} dB", st.global.output_gain_db),
        if mix.passthrough {
            "Pass-through on: everything above is skipped".to_owned()
        } else {
            let mut skipped = Vec::new();
            if mix.bypass.surround {
                skipped.push("surround");
            }
            if mix.bypass.eq {
                skipped.push("EQ");
            }
            if mix.bypass.dynamic {
                skipped.push("dynamic EQ");
            }
            if mix.bypass.placement {
                skipped.push("screen placement");
            }
            if skipped.is_empty() {
                "Nothing bypassed".to_owned()
            } else {
                format!("Bypassed: {}", skipped.join(", "))
            }
        },
    ];
    let mut col = column![].spacing(4);
    for l in lines {
        col = col.push(text(l).size(13));
    }
    section("Other settings for this app", col)
}
