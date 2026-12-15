// SPDX-License-Identifier: AGPL-3.0-only
use open_surround::{APP_NAME, App};

fn main() -> iced::Result {
    iced::application(App::new, App::update, App::view)
        .title(APP_NAME)
        .theme(App::theme)
        .window_size((1100.0, 700.0))
        .run()
}
