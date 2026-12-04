//! The Settings window (⌘,): appearance, fonts and terminal behavior.

use crate::preferences::{self, Preferences, ProviderSettings};
use crate::themes;
use elyra_core::ProviderKind;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::h_flex;
use gpui_kit::component::setting::{
    NumberFieldOptions, SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, TitleBar, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

struct SettingsWindow(Option<AnyWindowHandle>);

impl Global for SettingsWindow {}

/// CLI versions found for each provider (`None` = not found), filled in the
/// background when Settings opens.
#[derive(Default)]
struct ProviderStatus(std::collections::HashMap<ProviderKind, Option<String>>);

impl Global for ProviderStatus {}

fn refresh_provider_status(cx: &mut App) {
    let launches: Vec<(ProviderKind, Option<std::path::PathBuf>)> = ProviderKind::ALL
        .into_iter()
        .map(|kind| {
            let path = Preferences::global(cx)
                .launch(kind, None)
                .executable
                .or_else(|| elyra_provider::find_executable(kind));
            (kind, path)
        })
        .collect();
    let job = cx.background_executor().spawn(async move {
        launches
            .into_iter()
            .map(|(kind, path)| {
                let version = path.map(|path| {
                    elyra_provider::cli_version(&path).unwrap_or_else(|| path.display().to_string())
                });
                (kind, version)
            })
            .collect::<std::collections::HashMap<_, _>>()
    });
    cx.spawn(async move |cx| {
        let status = job.await;
        cx.update(|cx| {
            cx.set_global(ProviderStatus(status));
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Open the provider's sign-in command in Terminal, with its environment.
fn sign_in(kind: ProviderKind, cx: &mut App) {
    let Some(command) = elyra_provider::login_command(kind) else {
        return;
    };
    let launch = Preferences::global(cx).launch(kind, None);
    let command = match &launch.executable {
        Some(path) => {
            let rest = command.split_once(' ').map(|(_, rest)| rest).unwrap_or("");
            format!("{} {rest}", shell_quote(&path.display().to_string()))
        }
        None => command.to_string(),
    };
    let mut script = String::from("#!/bin/zsh -l\n");
    for (key, value) in &launch.env {
        script.push_str(&format!("export {key}={}\n", shell_quote(value)));
    }
    script.push_str(&format!(
        "echo 'Signing in to {}…'\n{command}\n",
        kind.label()
    ));
    let path = std::env::temp_dir().join(format!("elyra-sign-in-{}.command", kind.as_str()));
    let result = std::fs::write(&path, script).and_then(|()| {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
    });
    match result {
        Ok(()) => cx.open_with_system(&path),
        Err(err) => log::error!("sign-in script: {err}"),
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Open the Settings window, or bring the existing one to the front.
pub fn open(cx: &mut App) {
    // An editor may have been installed since the list was made.
    crate::editors::rescan();
    if let Some(handle) = cx.try_global::<SettingsWindow>().and_then(|w| w.0)
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let mut options = TitleBar::window_options();
    options.window_bounds = Some(WindowBounds::centered(size(px(860.), px(640.)), cx));
    options.window_min_size = Some(size(px(640.), px(420.)));
    refresh_provider_status(cx);
    match gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| SettingsView)) {
        Ok((handle, _)) => cx.set_global(SettingsWindow(Some(handle))),
        Err(err) => log::error!("opening settings: {err:#}"),
    }
}

struct SettingsView;

/// Development: `ELYRA_OPEN_PANEL=settings:<page>` opens Settings at that
/// page (from 0), for screenshots without input.
fn start_page() -> SelectIndex {
    let page = std::env::var("ELYRA_OPEN_PANEL")
        .ok()
        .and_then(|spec| spec.strip_prefix("settings:")?.parse().ok())
        .unwrap_or(0);
    SelectIndex {
        page_ix: page,
        group_ix: None,
    }
}

fn options(
    values: impl IntoIterator<Item = (String, String)>,
) -> Vec<(SharedString, SharedString)> {
    values
        .into_iter()
        .map(|(value, label)| (value.into(), label.into()))
        .collect()
}

fn same(values: Vec<String>) -> Vec<(SharedString, SharedString)> {
    options(values.into_iter().map(|v| (v.clone(), v)))
}

fn number(min: f64, max: f64, step: f64) -> NumberFieldOptions {
    NumberFieldOptions { min, max, step }
}

fn dropdown(
    choices: Vec<(SharedString, SharedString)>,
    get: impl Fn(&Preferences) -> String + 'static,
    set: impl Fn(&mut Preferences, String) + 'static,
) -> SettingField<SharedString> {
    SettingField::scrollable_dropdown(
        choices,
        move |cx| get(Preferences::global(cx)).into(),
        move |value, cx| preferences::update(cx, |prefs| set(prefs, value.to_string())),
    )
}

fn switch(
    get: impl Fn(&Preferences) -> bool + 'static,
    set: impl Fn(&mut Preferences, bool) + 'static,
) -> SettingField<bool> {
    SettingField::switch(
        move |cx| get(Preferences::global(cx)),
        move |value, cx| preferences::update(cx, |prefs| set(prefs, value)),
    )
}

fn number_field(
    range: NumberFieldOptions,
    get: impl Fn(&Preferences) -> f64 + 'static,
    set: impl Fn(&mut Preferences, f64) + 'static,
) -> SettingField<f64> {
    SettingField::number_input(
        range,
        move |cx| get(Preferences::global(cx)),
        move |value, cx| preferences::update(cx, |prefs| set(prefs, value)),
    )
}

impl SettingsView {
    fn pages(cx: &App) -> Vec<SettingPage> {
        let defaults = Preferences::default();
        let theme_choices = options(
            themes::all_names(cx)
                .into_iter()
                .map(|n| (n.to_string(), n.to_string())),
        );
        let all_themes = themes::all_names(cx);
        let light_choices = same(
            all_themes
                .iter()
                .filter(|n| !themes::is_dark(n))
                .cloned()
                .collect(),
        );
        let dark_choices = same(
            all_themes
                .iter()
                .filter(|n| themes::is_dark(n))
                .cloned()
                .collect(),
        );
        let mut editor_choices = vec![(String::new(), "Automatic".to_string())];
        editor_choices.extend(
            crate::editors::installed()
                .into_iter()
                .map(|e| (e.name.to_string(), e.name.to_string())),
        );
        let mono_fonts = preferences::mono_fonts(cx);
        let mut ui_fonts = vec![(String::new(), "System".to_string())];
        ui_fonts.extend(
            preferences::ui_fonts(cx)
                .into_iter()
                .map(|f| (f.clone(), f)),
        );
        let mut terminal_fonts = vec![(String::new(), "Same as code font".to_string())];
        terminal_fonts.extend(mono_fonts.iter().map(|f| (f.clone(), f.clone())));

        let appearance = SettingPage::new("Appearance")
            .icon(IconName::Palette)
            .resettable(true)
            .group(
                SettingGroup::new()
                    .title("Theme")
                    .item(
                        SettingItem::new(
                            "Color theme",
                            dropdown(theme_choices.clone(), |p| p.theme.clone(), |p, v| {
                                p.follow_system = false;
                                p.theme = v
                            })
                            .default_value(SharedString::from(defaults.theme.clone())),
                        )
                        .description("Applies to the whole window, including the terminal.")
                        .keywords(["tokyo night", "palenight", "dracula", "nord", "dark", "light"]),
                    )
                    .item(
                        SettingItem::new(
                            "Follow system appearance",
                            switch(|p| p.follow_system, |p, v| p.follow_system = v)
                                .default_value(defaults.follow_system),
                        )
                        .description("Switch between the light and dark theme below with macOS."),
                    )
                    .item(SettingItem::new(
                        "Light theme",
                        dropdown(light_choices, |p| p.light_theme.clone(), |p, v| {
                            if !p.follow_system && !themes::is_dark(&p.theme) {
                                p.theme = v.clone();
                            }
                            p.light_theme = v
                        })
                        .default_value(SharedString::from(defaults.light_theme.clone())),
                    ))
                    .item(SettingItem::new(
                        "Dark theme",
                        dropdown(dark_choices, |p| p.dark_theme.clone(), |p, v| {
                            if !p.follow_system && themes::is_dark(&p.theme) {
                                p.theme = v.clone();
                            }
                            p.dark_theme = v
                        })
                        .default_value(SharedString::from(defaults.dark_theme.clone())),
                    ))
                    .item(
                        SettingItem::new(
                            "Custom themes",
                            SettingField::render(|_, _, _| {
                                Button::new("open-themes-folder")
                                    .small()
                                    .label("Open folder")
                                    .on_click(|_, _, cx| {
                                        let dir = themes::custom_dir();
                                        let _ = std::fs::create_dir_all(&dir);
                                        cx.open_with_system(&dir);
                                    })
                            }),
                        )
                        .description(
                            "Put gpui-component theme files (*.json) in ~/.elyra/themes. They load at startup.",
                        ),
                    ),
            )
            .group(
                SettingGroup::new()
                    .title("Layout")
                    .item(
                        SettingItem::new(
                            "Conversation width",
                            number_field(number(0., 2400., 20.), |p| p.chat_width as f64, |p, v| {
                                p.chat_width = v.max(0.).round() as f32
                            })
                            .default_value(defaults.chat_width as f64),
                        )
                        .description("Maximum width of messages in points. 0 uses the full width."),
                    )
                    .item(SettingItem::new(
                        "Density",
                        dropdown(
                            options([
                                ("comfortable".to_string(), "Comfortable".to_string()),
                                ("compact".to_string(), "Compact".to_string()),
                            ]),
                            |p| p.density.clone(),
                            |p, v| p.density = v,
                        )
                        .default_value(SharedString::from(defaults.density.clone())),
                    )),
            )
            .group(
                SettingGroup::new()
                    .title("Interface font")
                    .item(
                        SettingItem::new(
                            "Font family",
                            dropdown(
                                options(ui_fonts),
                                |p| p.ui_font_family.clone(),
                                |p, v| p.ui_font_family = v,
                            )
                            .default_value(SharedString::default()),
                        )
                        .keywords(["font", "typeface"]),
                    )
                    .item(
                        SettingItem::new(
                            "Font size",
                            number_field(
                                number(10., 22., 1.),
                                |p| p.ui_font_size as f64,
                                |p, v| p.ui_font_size = v.round() as f32,
                            )
                            .default_value(defaults.ui_font_size as f64),
                        )
                        .description("Scales the whole interface."),
                    ),
            );

        let code = SettingPage::new("Code")
            .icon(IconName::Code)
            .resettable(true)
            .group(
                SettingGroup::new()
                    .title("Code font")
                    .description("Used for diffs, tool output and code in the transcript.")
                    .item(
                        SettingItem::new(
                            "Font family",
                            dropdown(
                                same(mono_fonts.clone()),
                                |p| p.mono_font_family.clone(),
                                |p, v| p.mono_font_family = v,
                            )
                            .default_value(SharedString::from(defaults.mono_font_family.clone())),
                        )
                        .keywords(["mono", "monaco", "menlo", "font"]),
                    )
                    .item(SettingItem::new(
                        "Font size",
                        number_field(
                            number(9., 24., 1.),
                            |p| p.mono_font_size as f64,
                            |p, v| p.mono_font_size = v.round() as f32,
                        )
                        .default_value(defaults.mono_font_size as f64),
                    )),
            )
            .group(
                SettingGroup::new()
                    .title("Commits and pull requests")
                    .item(
                        SettingItem::new(
                            "Conventional format",
                            switch(
                                |p| p.conventional_titles,
                                |p, v| p.conventional_titles = v,
                            )
                            .default_value(defaults.conventional_titles),
                        )
                        .description(format!(
                            "Commit messages and pull request titles as type(scope): summary, such as {}. Generated ones follow it, and Commit and Create check it.",
                            crate::conventional::EXAMPLE
                        ))
                        .keywords(["conventional", "commits", "pr", "title", "scope"]),
                    ),
            );

        let cursor_shapes = options([
            ("block".to_string(), "Block".to_string()),
            ("beam".to_string(), "Bar".to_string()),
            ("underline".to_string(), "Underline".to_string()),
        ]);
        let terminal = SettingPage::new("Terminal")
            .icon(IconName::SquareTerminal)
            .resettable(true)
            .group(
                SettingGroup::new()
                    .title("Font")
                    .item(SettingItem::new(
                        "Font family",
                        dropdown(options(terminal_fonts), |p| p.terminal_font_family.clone(), |p, v| {
                            p.terminal_font_family = v
                        })
                        .default_value(SharedString::default()),
                    ).keywords(["mono", "font", "nerd"]))
                    .item(SettingItem::new(
                        "Font size",
                        number_field(number(8., 32., 1.), |p| p.terminal_font_size as f64, |p, v| {
                            p.terminal_font_size = v.round() as f32
                        })
                        .default_value(defaults.terminal_font_size as f64),
                    ))
                    .item(SettingItem::new(
                        "Line height",
                        number_field(number(1.0, 2.0, 0.05), |p| p.terminal_line_height as f64, |p, v| {
                            p.terminal_line_height = ((v * 100.).round() / 100.) as f32
                        })
                        .default_value(defaults.terminal_line_height as f64),
                    )),
            )
            .group(
                SettingGroup::new()
                    .title("Cursor")
                    .item(SettingItem::new(
                        "Cursor shape",
                        dropdown(cursor_shapes, |p| p.terminal_cursor_shape.clone(), |p, v| {
                            p.terminal_cursor_shape = v
                        })
                        .default_value(SharedString::from(defaults.terminal_cursor_shape.clone())),
                    ).description("Programs such as vim can still change the shape."))
                    .item(SettingItem::new(
                        "Blinking cursor",
                        switch(|p| p.terminal_cursor_blink, |p, v| p.terminal_cursor_blink = v)
                            .default_value(defaults.terminal_cursor_blink),
                    )),
            )
            .group(
                SettingGroup::new()
                    .title("Keyboard & mouse")
                    .item(SettingItem::new(
                        "Use Option as Meta key",
                        switch(|p| p.terminal_option_as_meta, |p, v| p.terminal_option_as_meta = v)
                            .default_value(defaults.terminal_option_as_meta),
                    ).description(
                        "Sends Esc+key for ⌥-combinations (Emacs, readline). Leave off to type characters such as [ ] { } | @ ~ with ⌥ on Nordic keyboards.",
                    ).keywords(["alt", "meta", "option"]))
                    .item(SettingItem::new(
                        "Copy on select",
                        switch(|p| p.terminal_copy_on_select, |p, v| p.terminal_copy_on_select = v)
                            .default_value(defaults.terminal_copy_on_select),
                    ).description("Copy selected text to the clipboard immediately.")),
            )
            .group(
                SettingGroup::new()
                    .title("Shell")
                    .item(SettingItem::new(
                        "Shell command",
                        SettingField::input(
                            |cx| Preferences::global(cx).terminal_shell.clone().into(),
                            |value, cx| {
                                preferences::update(cx, |p| p.terminal_shell = value.trim().to_string())
                            },
                        )
                        .default_value(SharedString::default()),
                    ).description("Leave empty for your login shell. Applies to new terminals."))
                    .item(SettingItem::new(
                        "Scrollback lines",
                        number_field(number(0., 200_000., 1000.), |p| p.terminal_scrollback as f64, |p, v| {
                            p.terminal_scrollback = v.max(0.) as usize
                        })
                        .default_value(defaults.terminal_scrollback as f64),
                    )),
            );

        let general = SettingPage::new("General")
            .icon(IconName::Settings)
            .resettable(true)
            .group(
                SettingGroup::new().title("External editor").item(
                    SettingItem::new(
                        "Open projects in",
                        dropdown(
                            options(editor_choices),
                            |p| p.editor.clone(),
                            |p, v| p.editor = v,
                        )
                        .default_value(SharedString::default()),
                    )
                    .description("Used by ⌘O and the Open button in the title bar.")
                    .keywords(["vscode", "cursor", "zed", "editor", "ide"]),
                ),
            )
            .group(
                SettingGroup::new()
                    .title("Updates")
                    .item(
                        SettingItem::new(
                            "Check for updates automatically",
                            switch(|p| p.check_updates, |p, v| p.check_updates = v)
                                .default_value(defaults.check_updates),
                        )
                        .description("Looks for a newer release on GitHub at launch and every six hours."),
                    )
                    .item(
                        SettingItem::new(
                            "Download and install updates automatically",
                            switch(|p| p.auto_update, |p, v| p.auto_update = v)
                                .default_value(defaults.auto_update),
                        )
                        .description(
                            "Downloads and verifies new versions in the background. They install when you restart or quit.",
                        ),
                    ),
            )
            .group(
                SettingGroup::new()
                    .title("Phone")
                    .description(
                        "While Elyra Workspace isn't the active app, a thread that needs you or finishes sends a push through ntfy. Install the ntfy app and subscribe to the topic below. Allow, Deny and an answer's options have buttons; publish to the topic followed by -reply to answer in your own words or send the last thread a message. Pushes and answers go through the ntfy server: use your own for privacy. Anyone who knows the topic can read and answer, so keep it private.",
                    )
                    .item(SettingItem::new(
                        "Push to the phone while you're away",
                        switch(
                            |p| p.phone_notifications,
                            |p, v| {
                                p.phone_notifications = v;
                                if v && p.phone_topic.trim().is_empty() {
                                    p.phone_topic = crate::phone::new_topic();
                                }
                            },
                        )
                        .default_value(false),
                    ))
                    .item(
                        SettingItem::new(
                            "ntfy server",
                            SettingField::input(
                                |cx| Preferences::global(cx).phone_server.clone().into(),
                                |value, cx| {
                                    preferences::update(cx, |prefs| {
                                        prefs.phone_server = value.trim().to_string()
                                    })
                                },
                            )
                            .default_value(SharedString::from("https://ntfy.sh")),
                        )
                        .description("https://ntfy.sh, or your own ntfy server."),
                    )
                    .item(
                        SettingItem::new(
                            "Topic",
                            SettingField::input(
                                |cx| Preferences::global(cx).phone_topic.clone().into(),
                                |value, cx| {
                                    preferences::update(cx, |prefs| {
                                        prefs.phone_topic = value.trim().to_string()
                                    })
                                },
                            )
                            .default_value(SharedString::default()),
                        )
                        .description("Made for you when you turn it on. Subscribe to it in the ntfy app."),
                    )
                    .item(SettingItem::new(
                        "Try it",
                        SettingField::render(|_, _, _| {
                            Button::new("phone-test")
                                .small()
                                .label("Send a test push")
                                .on_click(|_, window, cx| {
                                    use gpui_kit::component::WindowExt as _;
                                    use gpui_kit::component::notification::Notification;
                                    let note = match crate::phone::send_test(cx) {
                                        Ok(()) => Notification::success("Sent. It should arrive on your phone in a moment."),
                                        Err(err) => Notification::warning(err),
                                    };
                                    window.push_notification(note, cx);
                                })
                                .into_any_element()
                        }),
                    )),
            );

        let mut providers = SettingPage::new("Providers")
            .icon(IconName::Bot)
            .resettable(true);
        for kind in ProviderKind::ALL {
            providers = providers.group(provider_group(kind, cx));
        }

        vec![
            general,
            appearance,
            code,
            terminal,
            providers,
            turns_page(),
            external_page(),
            felagi_page(),
        ]
    }
}

fn felagi_page() -> SettingPage {
    SettingPage::new("Félagi").icon(IconName::SquareKanban).group(
        SettingGroup::new()
            .title("Tasks and time")
            .description(
                "Elyra Félagi issues on the task board, work started from them in a thread, and what was done, its status and the hours written back.",
            )
            .item(SettingItem::new(
                "Connection",
                SettingField::render(|_, _, cx| render_felagi_connection(cx)),
            )),
    )
    .group(
        SettingGroup::new()
            .title("Run Félagi's agents on this Mac")
            .description(
                "Elyra Workspace becomes one of Félagi's runtimes: work Félagi gives an agent is claimed here and runs as a thread in the project whose repository it names, where you can watch it and step in. What the agent does is sent to Félagi as it happens, and the result when its turn ends. Needs a daemon token (Félagi → Admin → Runtimes → Connect a machine).",
            )
            .item(SettingItem::new(
                "Run agents here",
                switch(|p| p.felagi_runtime, |p, v| p.felagi_runtime = v).default_value(false),
            ))
            .item(
                SettingItem::new(
                    "Machine name",
                    SettingField::input(
                        |cx| Preferences::global(cx).felagi_runtime_name.clone().into(),
                        |value, cx| {
                            preferences::update(cx, |prefs| {
                                prefs.felagi_runtime_name = value.trim().to_string()
                            })
                        },
                    )
                    .default_value(SharedString::default()),
                )
                .description("How this Mac is listed among Félagi's runtimes. Make it unique, such as kh-macbook. Blank uses the computer's name."),
            )
            .item(SettingItem::new(
                "Daemon token",
                SettingField::render(|_, _, cx| render_felagi_daemon_token(cx)),
            ))
            .item(SettingItem::new(
                "Status",
                SettingField::render(|_, _, cx| {
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::felagi_runtime::status(cx))
                        .into_any_element()
                }),
            )),
    )
}

fn render_felagi_daemon_token(cx: &mut App) -> AnyElement {
    let Some(app) = preferences::app_state(cx) else {
        return div().into_any_element();
    };
    let Some(connection) = crate::felagi::connection(&app.read(cx).store) else {
        return div()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child("Connect Félagi above first.")
            .into_any_element();
    };
    let has_token = crate::felagi::daemon_token(&connection.url).is_some();
    let url = connection.url.clone();
    h_flex()
        .gap_2()
        .text_sm()
        .child(
            div()
                .flex_1()
                .text_color(cx.theme().muted_foreground)
                .child(if has_token {
                    "Kept in the Keychain"
                } else {
                    "Not set"
                }),
        )
        .child(
            Button::new("felagi-daemon-token")
                .xsmall()
                .outline()
                .label(if has_token { "Replace…" } else { "Set…" })
                .on_click(move |_, window, cx| felagi_daemon_token_dialog(url.clone(), window, cx)),
        )
        .when(has_token, |this| {
            let url = connection.url.clone();
            this.child(
                Button::new("felagi-daemon-forget")
                    .xsmall()
                    .ghost()
                    .label("Remove")
                    .on_click(move |_, window, _| {
                        crate::felagi::forget_daemon_token(&url);
                        window.refresh();
                    }),
            )
        })
        .into_any_element()
}

fn felagi_daemon_token_dialog(url: String, window: &mut Window, cx: &mut App) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::input::{Input, InputState};
    let token = cx.new(|cx| InputState::new(window, cx).placeholder("fdt_…"));
    window.open_dialog(cx, move |dialog, _, cx| {
        let (token, url) = (token.clone(), url.clone());
        dialog
            .title("Félagi daemon token")
            .w(px(520.))
            .child(
                v_flex()
                    .gap_2()
                    .child(Input::new(&token).mask_toggle())
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("In Félagi: Admin → Runtimes → Connect a machine. It starts with fdt_ and is kept in the macOS Keychain."),
                    ),
            )
            .footer(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("felagi-daemon-cancel")
                            .small()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("felagi-daemon-save")
                            .small()
                            .primary()
                            .label("Save")
                            .on_click(move |_, window, cx| {
                                let secret = token.read(cx).value().trim().to_string();
                                if secret.is_empty() {
                                    return;
                                }
                                if let Err(err) = crate::felagi::save_daemon_token(&url, &secret) {
                                    log::warn!("{err:#}");
                                }
                                window.close_dialog(cx);
                                window.refresh();
                            }),
                    ),
            )
    });
}

fn render_felagi_connection(cx: &mut App) -> AnyElement {
    let Some(app) = preferences::app_state(cx) else {
        return div().into_any_element();
    };
    let connection = crate::felagi::connection(&app.read(cx).store);
    let summary = match &connection {
        Some(c) => format!(
            "{} as {} · {} · {}",
            c.workspace,
            c.user,
            c.url,
            if c.can_write {
                "read and write"
            } else {
                "read only"
            }
        ),
        None => "Not connected".to_string(),
    };
    let connect_app = app.clone();
    h_flex()
        .gap_2()
        .text_sm()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(cx.theme().muted_foreground)
                .child(summary),
        )
        .child(
            Button::new("felagi-connect")
                .xsmall()
                .outline()
                .label(if connection.is_some() {
                    "Change…"
                } else {
                    "Connect…"
                })
                .on_click(move |_, window, cx| {
                    felagi_connect_dialog(connect_app.clone(), window, cx)
                }),
        )
        .when_some(connection, |this, connection| {
            this.child(
                Button::new("felagi-disconnect")
                    .xsmall()
                    .ghost()
                    .label("Disconnect")
                    .on_click(move |_, window, cx| {
                        crate::felagi::forget_token(&connection.url);
                        crate::felagi::save_connection(&app.read(cx).store, None);
                        window.refresh();
                    }),
            )
        })
        .into_any_element()
}

/// Ask for the address and a personal token, check them against `/me`, and
/// keep the token in the Keychain.
fn felagi_connect_dialog(
    app: Entity<crate::app_state::AppState>,
    window: &mut Window,
    cx: &mut App,
) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::input::{Input, InputState};
    let current = crate::felagi::connection(&app.read(cx).store);
    let url = cx.new(|cx| {
        let mut state = InputState::new(window, cx).placeholder("https://felagi.example.com");
        if let Some(current) = &current {
            state.set_value(current.url.clone(), window, cx);
        }
        state
    });
    let token = cx.new(|cx| InputState::new(window, cx).placeholder("fat_…"));
    let status = cx.new(|_| String::new());
    window.open_dialog(cx, move |dialog, _, cx| {
        let (url, token, status, app) = (url.clone(), token.clone(), status.clone(), app.clone());
        let message = status.read(cx).clone();
        dialog
            .title("Connect to Félagi")
            .w(px(520.))
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_sm().child("Address"))
                            .child(Input::new(&url)),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_sm().child("Personal token"))
                            .child(Input::new(&token).mask_toggle())
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Make one in Félagi under Settings → API tokens, with Read and write so work can be reported back. It is kept in the macOS Keychain."),
                            ),
                    )
                    .when(!message.is_empty(), |this| {
                        this.child(div().text_sm().text_color(cx.theme().danger).child(message))
                    }),
            )
            .footer(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("felagi-cancel")
                            .small()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("felagi-check")
                            .small()
                            .primary()
                            .label("Connect")
                            .on_click(move |_, window, cx| {
                                let address = url.read(cx).value().trim().trim_end_matches('/').to_string();
                                let secret = token.read(cx).value().trim().to_string();
                                if address.is_empty() || secret.is_empty() {
                                    status.update(cx, |s, cx| {
                                        *s = "Give the address and a token.".into();
                                        cx.notify();
                                    });
                                    window.refresh();
                                    return;
                                }
                                let (status, app) = (status.clone(), app.clone());
                                let job = cx.background_executor().spawn(async move {
                                    let me = crate::felagi::Client::new(&address, &secret).me()?;
                                    crate::felagi::save_token(&me.url, &secret)?;
                                    anyhow::Ok(me)
                                });
                                window
                                    .spawn(cx, async move |cx| {
                                        let result = job.await;
                                        let _ = cx.update(|window, cx| match result {
                                            Ok(me) => {
                                                crate::felagi::save_connection(&app.read(cx).store, Some(&me));
                                                window.close_dialog(cx);
                                                window.refresh();
                                            }
                                            Err(err) => {
                                                status.update(cx, |s, cx| {
                                                    *s = format!("{err:#}");
                                                    cx.notify();
                                                });
                                                window.refresh();
                                            }
                                        });
                                    })
                                    .detach();
                            }),
                    ),
            )
    });
}

fn turns_page() -> SettingPage {
    SettingPage::new("After each turn")
        .icon(IconName::ShieldCheck)
        .resettable(true)
        .group(
            SettingGroup::new()
                .title("Checks after each turn")
                .description(
                    "Set a project's check command (tests, lint) in its settings. It runs after every turn that changed files; the thread is done when it passes.",
                )
                .item(
                    SettingItem::new(
                        "Automatic fixes when checks fail",
                        number_field(
                            number(0., 10., 1.),
                            |p| p.check_fix_attempts as f64,
                            |p, v| p.check_fix_attempts = v.max(0.).round() as u32,
                        )
                        .default_value(2.),
                    )
                    .description(
                        "The output goes back to the agent this many times before the thread is handed to you. 0 only reports the failure.",
                    ),
                )
                .item(
                    SettingItem::new(
                        "Test the tests after green checks",
                        number_field(
                            number(0., 10., 1.),
                            |p| p.mutation_changes as f64,
                            |p, v| p.mutation_changes = v.max(0.).round() as u32,
                        )
                        .default_value(4.),
                    )
                    .description(
                        "Once the checks pass, Elyra makes this many small changes to the lines the instruction added, such as a flipped comparison, and runs the checks again with each in a temporary copy. What they still pass with is code no test guards. 0 turns it off.",
                    ),
                )
                .item(
                    SettingItem::new(
                        "Only for checks that take at most",
                        number_field(
                            number(5., 600., 5.),
                            |p| p.mutation_max_check_secs as f64,
                            |p, v| p.mutation_max_check_secs = v.max(5.).round() as u32,
                        )
                        .default_value(30.),
                    )
                    .description(
                        "Seconds. The checks run once per change, in the background, so slower ones are left out. A new message stops it; it runs again after that turn's checks pass.",
                    ),
                ),
        )
        .group(
            SettingGroup::new().title("Stuck agents").item(
                SettingItem::new(
                    "When an agent goes round in circles",
                    dropdown(
                        options([
                            ("ask".to_string(), "Ask me".to_string()),
                            ("start_over".to_string(), "Start over on its own".to_string()),
                            ("off".to_string(), "Do nothing".to_string()),
                        ]),
                        |p| p.stuck_agents.clone(),
                        |p, v| p.stuck_agents = v,
                    )
                    .default_value(SharedString::from("ask")),
                )
                .description(
                    "While a turn runs, Elyra watches for the same command failing the same way three times, or six tool calls failing in a row. Starting over stops the agent, puts the files back to how they were before the turn and has it try again with the escalation model.",
                ),
            ),
        )
        .group(
            SettingGroup::new().title("Plans").item(
                SettingItem::new(
                    "Cross-examine every plan with",
                    dropdown(
                        options(
                            std::iter::once((String::new(), "Only when I ask".to_string())).chain(
                                elyra_core::ProviderKind::ALL
                                    .into_iter()
                                    .map(|kind| (kind.as_str().to_string(), kind.label().to_string())),
                            ),
                        ),
                        |p| p.cross_examine_with.clone(),
                        |p, v| p.cross_examine_with = v,
                    )
                    .default_value(SharedString::from("")),
                )
                .description(
                    "When an agent presents a plan, this agent checks it against the code in a read-only side chat before you approve it, and its objections appear under the plan. Not for plans by the same agent.",
                ),
            )
            .item(
                SettingItem::new(
                    "Hold turns to the approved plan",
                    switch(|p| p.hold_to_plan, |p, v| p.hold_to_plan = v).default_value(false),
                )
                .description(
                    "After each turn of a message whose plan you approved, files it changed that the plan doesn't name (or that aren't in a folder it names) are listed on a card: put them back or allow them. The checks wait for your answer. Lock files go with their manifest and tests with the file they are named after.",
                ),
            ),
        )
        .group(
            SettingGroup::new().title("Thread goals").item(
                SettingItem::new(
                    "Automatic turns per goal",
                    number_field(number(1., 100., 1.), |p| p.goal_max_turns as f64, |p, v| {
                        p.goal_max_turns = v.max(1.).round() as u32
                    })
                    .default_value(10.),
                )
                .description("A goal pauses after this many turns without being achieved."),
            ),
        )
        .group(
            SettingGroup::new()
                .title("Choosing the agent")
                .description("From how the agents have done on your code: checks green on the first try, the code you kept, and cost.")
                .item(
                    SettingItem::new(
                        "Pick the agent from your stats",
                        switch(|p| p.auto_route, |p, v| p.auto_route = v).default_value(false),
                    )
                    .description(
                        "When a new thread's first message points at a part of the code where one agent has clearly done better (checks green on the first try, then cost), give it that agent. Off: it is only suggested above the message box.",
                    ),
                )
.item(
                    SettingItem::new(
                        "Warm start (experiment)",
                        switch(|p| p.warm_start, |p, v| p.warm_start = v).default_value(false),
                    )
                    .description(
                        "Before a new thread's first message reaches the agent, Elyra looks its names up in the project's symbol index and earlier threads and puts what it found first, to save the agent its first searches. Half the new threads start without it, for comparison; Stats shows how the first turns of both went.",
                    ),
                ),
        )
}

fn external_page() -> SettingPage {
    SettingPage::new("Agents & MCP")
        .icon(IconName::Network)
        .group(
            SettingGroup::new()
                .title("Agent gateway")
                .item(
                    SettingItem::new(
                        "Let agents manage threads",
                        switch(|p| p.agent_gateway, |p, v| p.agent_gateway = v)
                            .default_value(false),
                    )
                    .description(
                        "Gives Claude Code, Codex, Elyra and ACP agents MCP tools to list, read, create, message and wait for threads, so one agent can fan out work, and to look at local pages in the thread's browser. Applies to agents started afterwards.",
                    ),
                )
.item(SettingItem::new(
                    "Server",
                    SettingField::render(|_, _, cx| {
                        div()
                            .text_sm()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(cx.theme().muted_foreground)
                            .child(crate::gateway::url(cx).unwrap_or_else(|| "not running".into()))
                    }),
                ))
.item(
                    SettingItem::new(
                        "Agents changing other threads",
                        SettingField::render(|_, _, cx| render_thread_pairs(cx)),
                    )
                    .description(
                        "The first time an agent messages, stops, renames or archives another thread, or opens a page in its browser, you are asked. Always allow remembers the pair.",
                    ),
                ),
        )
        .group(
            SettingGroup::new()
                .title("Grove")
                .description("For projects Elyra Grove runs as an app.")
                .item(
                    SettingItem::new(
                        "Grove tools for agents",
                        switch(|p| p.grove_mcp, |p, v| p.grove_mcp = v).default_value(true),
                    )
                    .description(
                        "In projects Elyra Grove runs as an app, agents also get Grove's MCP server, read-only: its sites, recent requests, request chains and explain bundles, logs and database schema. Applies to agents started afterwards.",
                    ),
                )
.item(
                    SettingItem::new(
                        "Grove runs worktrees",
                        switch(|p| p.grove_worktrees, |p, v| p.grove_worktrees = v)
                            .default_value(true),
                    )
                    .description(
                        "In projects Elyra Grove runs as an app, a thread's new worktree is made by Grove (grove try): it gets its own copy of the database, migrated, and its own .test address, which opens in the thread's browser.",
                    ),
                )
.item(
                    SettingItem::new(
                        "Database in checkpoints",
                        switch(|p| p.grove_db_checkpoints, |p, v| p.grove_db_checkpoints = v)
                            .default_value(true),
                    )
                    .description(
                        "In projects Elyra Grove runs as an app, the checkpoint before each turn also snapshots the app's database (SQLite, MySQL, PostgreSQL or ElyraSQL), and restoring the checkpoint restores it. The latest 10 per thread are kept.",
                    ),
                ),
        )
        .group(
            SettingGroup::new()
                .title("External clients")
                .description(
                    "Pair Claude Desktop, Codex or another MCP client to control Elyra Workspace. Each client gets its own token; revoke it any time.",
                )
                .item(SettingItem::new(
                    "Paired clients",
                    SettingField::render(|_, _, cx| render_clients(cx)),
                )),
        )
        .group(
            SettingGroup::new()
                .title("Activity")
                .description("Every gateway call, newest first.")
                .item(SettingItem::new(
                    "Audit log",
                    SettingField::render(|_, _, cx| render_audit(cx)),
                )),
        )
}

fn render_thread_pairs(cx: &mut App) -> AnyElement {
    let Some(app) = preferences::app_state(cx) else {
        return div().into_any_element();
    };
    let count = crate::thread_access::approved(app.read(cx)).len();
    h_flex()
        .gap_2()
        .text_sm()
        .child(
            div()
                .text_color(cx.theme().muted_foreground)
                .child(match count {
                    0 => "No pairs remembered".to_string(),
                    1 => "1 pair remembered".to_string(),
                    n => format!("{n} pairs remembered"),
                }),
        )
        .when(count > 0, |this| {
            this.child(
                Button::new("forget-thread-pairs")
                    .xsmall()
                    .outline()
                    .label("Forget")
                    .on_click(move |_, window, cx| {
                        crate::thread_access::forget_all(app.read(cx));
                        window.refresh();
                    }),
            )
        })
        .into_any_element()
}

fn render_clients(cx: &mut App) -> AnyElement {
    let Some(app) = preferences::app_state(cx) else {
        return div().into_any_element();
    };
    let clients = app.read(cx).store.mcp_clients().unwrap_or_default();
    let url = crate::gateway::url(cx).unwrap_or_default();
    let copy = |id: String, label: &'static str, text: String| {
        Button::new(SharedString::from(id))
            .xsmall()
            .ghost()
            .label(label)
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
            })
    };
    let rows = clients.into_iter().map(|client| {
        let id = client.id;
        let used = client
            .last_used_at
            .map(|t| {
                format!(
                    "used {} ago",
                    crate::workspace::format_age(chrono::Utc::now() - t)
                )
            })
            .unwrap_or_else(|| "never used".into());
        let scope = match client.scope {
            elyra_core::ClientScope::Full => "full access",
            elyra_core::ClientScope::ReadOnly => "read-only",
        };
        let revoke_app = app.clone();
        v_flex()
            .gap_1()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .gap_2()
                    .child(div().text_sm().child(client.name.clone()))
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{scope} · {used}")),
                    )
                    .child(
                        Button::new(SharedString::from(format!("revoke-{id}")))
                            .xsmall()
                            .ghost()
                            .icon(IconName::Trash)
                            .tooltip("Revoke")
                            .on_click(move |_, _, cx| {
                                crate::gateway::revoke_client(&revoke_app, id, cx)
                            }),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(copy(
                        format!("copy-desktop-{id}"),
                        "Copy Claude Desktop config",
                        crate::gateway::client_config("claude-desktop", &url, &client.token),
                    ))
                    .child(copy(
                        format!("copy-codex-{id}"),
                        "Copy Codex config",
                        crate::gateway::client_config("codex", &url, &client.token),
                    ))
                    .child(copy(
                        format!("copy-cc-{id}"),
                        "Copy Claude Code command",
                        crate::gateway::client_config("claude-code", &url, &client.token),
                    )),
            )
    });
    let (read_app, full_app) = (app.clone(), app.clone());
    v_flex()
        .w_full()
        .gap_1()
        .children(rows)
        .child(
            h_flex()
                .gap_2()
                .pt_1()
                .child(
                    Button::new("pair-read")
                        .small()
                        .label("Pair read-only client")
                        .on_click(move |_, _, cx| {
                            crate::gateway::pair_client(
                                &read_app,
                                elyra_core::ClientScope::ReadOnly,
                                cx,
                            );
                        }),
                )
                .child(
                    Button::new("pair-full")
                        .small()
                        .label("Pair full-access client")
                        .on_click(move |_, _, cx| {
                            crate::gateway::pair_client(
                                &full_app,
                                elyra_core::ClientScope::Full,
                                cx,
                            );
                        }),
                ),
        )
        .into_any_element()
}

fn render_audit(cx: &mut App) -> AnyElement {
    let Some(app) = preferences::app_state(cx) else {
        return div().into_any_element();
    };
    let entries = app.read(cx).store.audit_log(40).unwrap_or_default();
    if entries.is_empty() {
        return div()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child("No calls yet.")
            .into_any_element();
    }
    v_flex()
        .w_full()
        .children(entries.into_iter().map(|entry| {
            h_flex()
                .gap_2()
                .text_xs()
                .child(
                    div()
                        .w(px(110.))
                        .flex_none()
                        .text_color(cx.theme().muted_foreground)
                        .child(
                            entry
                                .at
                                .with_timezone(&chrono::Local)
                                .format("%d.%m %H:%M:%S")
                                .to_string(),
                        ),
                )
                .child(
                    div()
                        .w(px(150.))
                        .flex_none()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(entry.client),
                )
                .child(
                    div()
                        .w(px(120.))
                        .flex_none()
                        .text_color(if entry.ok {
                            cx.theme().foreground
                        } else {
                            cx.theme().danger
                        })
                        .child(entry.tool),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(cx.theme().muted_foreground)
                        .child(entry.detail),
                )
        }))
        .into_any_element()
}

fn provider_field(
    kind: ProviderKind,
    get: impl Fn(&ProviderSettings) -> String + 'static,
    set: impl Fn(&mut ProviderSettings, String) + 'static,
) -> SettingField<SharedString> {
    SettingField::input(
        move |cx| get(&Preferences::global(cx).provider(kind)).into(),
        move |value, cx| {
            preferences::update(cx, |prefs| {
                let entry = prefs
                    .providers
                    .entry(kind.as_str().to_string())
                    .or_default();
                set(entry, value.trim().to_string());
            })
        },
    )
    .default_value(SharedString::default())
}

fn provider_group(kind: ProviderKind, cx: &App) -> SettingGroup {
    let custom = kind == ProviderKind::CustomAcp;
    let acp = elyra_provider::acp::is_acp(kind);
    let status = cx
        .try_global::<ProviderStatus>()
        .and_then(|status| status.0.get(&kind).cloned());
    let install = elyra_provider::install_info(kind);
    let mut group = SettingGroup::new()
        .title(kind.label())
        .item(SettingItem::new(
            "Status",
            SettingField::render(move |_, _, cx| {
                let (text, ok) = match &status {
                    None => ("Checking…".to_string(), false),
                    Some(Some(version)) => (format!("Installed · {version}"), true),
                    Some(None) if custom => ("Set the command below".to_string(), false),
                    Some(None) => (
                        format!("Not found · {}", install.map(|i| i.1).unwrap_or("")),
                        false,
                    ),
                };
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(if ok {
                                cx.theme().success
                            } else {
                                cx.theme().muted_foreground
                            })
                            .child(text),
                    )
                    .when(elyra_provider::login_command(kind).is_some(), |this| {
                        this.child(
                            Button::new(SharedString::from(format!("sign-in-{}", kind.as_str())))
                                .small()
                                .label("Sign in…")
                                .on_click(move |_, _, cx| sign_in(kind, cx)),
                        )
                    })
            }),
        ))
        .item(
            SettingItem::new(
                "Enabled",
                SettingField::switch(
                    move |cx| !Preferences::global(cx).provider(kind).disabled,
                    move |value, cx| {
                        preferences::update(cx, |prefs| {
                            prefs
                                .providers
                                .entry(kind.as_str().to_string())
                                .or_default()
                                .disabled = !value;
                        })
                    },
                )
                .default_value(true),
            )
            .description("Offer this provider for new threads."),
        )
        .item(
            SettingItem::new(
                if custom { "Command" } else { "Executable" },
                provider_field(kind, |p| p.path.clone(), |p, v| p.path = v),
            )
            .description(if custom {
                "Path of an agent that speaks the Agent Client Protocol over stdio."
            } else {
                "Leave empty to find it on PATH."
            }),
        );
    if acp {
        group = group.item(
            SettingItem::new(
                "Arguments",
                provider_field(kind, |p| p.args.clone(), |p, v| p.args = v),
            )
            .description(match elyra_provider::acp::agent(kind) {
                Some(agent) => format!("Leave empty for `{}`.", agent.args.join(" ")),
                None => "For example `--acp`.".to_string(),
            }),
        );
    }
    group
        .item(
            SettingItem::new(
                "Environment",
                provider_field(kind, |p| p.env.clone(), |p, v| p.env = v),
            )
            .description("Extra variables, e.g. `API_KEY=… HTTPS_PROXY=…`."),
        )
        .item(
            SettingItem::new(
                "Accounts",
                provider_field(kind, |p| p.accounts.clone(), |p, v| p.accounts = v),
            )
            .description(
                "Named environments to pick per thread, e.g. `work: CLAUDE_CONFIG_DIR=~/.claude-work; personal: CLAUDE_CONFIG_DIR=~/.claude`.",
            ),
        )
        .item(
            SettingItem::new(
                "Escalation model",
                provider_field(
                    kind,
                    |p| p.escalation_model.clone(),
                    |p, v| p.escalation_model = v,
                ),
            )
            .description(
                "When the checks or journeys still fail after an automatic fix, the next fix uses this model and the highest effort, e.g. `opus`; the thread goes back to its own afterwards. Empty: the same model at the highest effort.",
            ),
        )
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                TitleBar::new().child(
                    div()
                        .w_full()
                        .text_sm()
                        .text_center()
                        .text_color(cx.theme().muted_foreground)
                        .child("Settings"),
                ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    Settings::new("elyra-settings")
                        .pages(Self::pages(cx))
                        .default_selected_index(start_page()),
                ),
            )
    }
}
