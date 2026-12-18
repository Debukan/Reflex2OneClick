use crate::installer::Settings;
use crate::profile::{Generation, Profile};
use crate::releases::Backend;
use crate::theme as t;
use eframe::egui::{self, RichText};

pub fn editor(ctx: &egui::Context, p: &mut Profile, settings: &mut Settings) -> bool {
    let ru = settings.russian;
    let l = |en: &'static str, ru_text: &'static str| if ru { ru_text } else { en };

    let mut close = false;
    let modal = egui::Modal::new("game-profile".into()).show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 56.).clamp(360., 540.));
        ui.spacing_mut().item_spacing.y = 8.;
        let name = p
            .exe
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        ui.label(RichText::new(format!("{}   /   {}", p.backend.label(), name)).font(t::sora(16.)));
        ui.label(
            RichText::new(p.backend.ini())
                .font(t::mono(11.))
                .color(t::TEXT_OFF),
        )
        .on_hover_text(p.exe.display().to_string());
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt(p.id())
            .max_height((ctx.content_rect().height() - 224.).max(125.))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                controls(ui, p, settings, &name);
            });
        ui.separator();
        ui.label(
            RichText::new(if p.message.is_empty() {
                l(
                    "Close the game before saving. Existing settings are backed up.",
                    "Перед записью закрой игру. Текущие настройки сохранятся в копии.",
                )
            } else {
                p.message.as_str()
            })
            .font(t::plex(12.))
            .color(t::TEXT_SOFT),
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    p.dirty(),
                    egui::Button::new(
                        RichText::new(l("Save to game", "Записать в игру")).color(t::BG),
                    )
                    .fill(t::ACCENT),
                )
                .clicked()
            {
                p.message = match p.save(false) {
                    Ok(()) => l(
                        "Saved. Settings take effect on launch.",
                        "Сохранено. Изменения вступят в силу при запуске.",
                    )
                    .into(),
                    Err(e) => format!("{e:#}"),
                };
            }
            if ui.button(l("Reload", "Перечитать")).clicked() {
                match Profile::open(&p.exe, p.backend) {
                    Ok(new) => *p = new,
                    Err(e) => p.message = format!("{e:#}"),
                }
            }
            if ui
                .button(if p.dirty() {
                    l("Discard", "Отменить правки")
                } else {
                    l("Close", "Закрыть")
                })
                .clicked()
            {
                close = true;
            }
        });
    });
    close || !p.dirty() && modal.should_close()
}

fn controls(ui: &mut egui::Ui, p: &mut Profile, settings: &mut Settings, name: &str) {
    let ru = settings.russian;
    let l = |en: &'static str, ru_text: &'static str| if ru { ru_text } else { en };
    let warp = p.backend == Backend::Warp;
    ui.horizontal_wrapped(|ui| {
        let fg = match p.fg {
            Generation::Unknown => l("No FG evidence", "Нет данных о генерации").into(),
            Generation::Stopped => l("FG stopped", "Генерация остановлена").into(),
            Generation::Seen(Some(n)) => format!("Frame Generation ×{n}"),
            Generation::Seen(None) => l("FG detected", "Обнаружена генерация").into(),
        };
        ui.label(RichText::new(format!("ReShade.log   ·   {fg}")).font(t::plex_semibold(13.)));
        if warp
            && matches!(p.fg, Generation::Seen(_))
            && ui
                .button(l("Use game frames", "Выводить в кадрах игры"))
                .clicked()
        {
            p.values.insert("FrameGenerationSupport".into(), 1);
            p.values.insert("PresentMode".into(), 0);
        }
    });
    if name.eq_ignore_ascii_case("witcher3.exe") {
        ui.label(RichText::new(l("The Witcher 3 DX12 · Reflex2Warp kept the HUD steadier than MFG Unlock in our 4K test.","Ведьмак 3 DX12 · В нашем тесте в 4K Reflex2Warp лучше сохранял игровой интерфейс.")).color(t::WARN));
        ui.label(if warp {
            l("Game frames, DLSS FG support, HUD and character protection.",
              "Вывод в кадрах игры, поддержка DLSS FG, защита интерфейса и персонажа.")
        } else {
            l("Keep HUD, character and foreground in place. Limit third-person lead to 8 ms.",
              "Защита интерфейса, персонажа и переднего плана. Опережение от третьего лица до 8 мс.")
        });
        if ui
            .button(l(
                "Preview recommended settings",
                "Предпросмотр рекомендаций",
            ))
            .clicked()
        {
            p.preview_witcher();
            p.message = l(
                "Preview only. Save to game to apply.",
                "Предпросмотр. Для применения нажми «Записать в игру».",
            )
            .into();
        }
    }
    if p.values[if warp { "HudEnable" } else { "KeepHud" }] == 0 {
        ui.colored_label(
            t::WARN,
            l(
                "HUD protection is off. Check the minimap during turns.",
                "Защита интерфейса выключена. Проверь мини-карту при поворотах.",
            ),
        );
    }
    if !warp {
        ui.label(l("Higher lead can distort edges and the HUD. Start at 8 ms in third person.","При большом опережении могут искажаться края и интерфейс. Начни с 8 мс от третьего лица."));
    }
    ui.add_space(3.);
    let mut last_overlay = false;
    for field in p.backend.fields() {
        let key = field.key;
        let label = if ru { field.ru } else { field.en };
        if key.starts_with("PerfOverlay") && !last_overlay {
            ui.separator();
            last_overlay = true;
        }
        let own = warp && p.values["PresentMode"] == 1;
        if !own && matches!(key, "PresentQueuedFrames" | "PresentFpsCap") {
            continue;
        }
        let value = p.values.get_mut(key).unwrap();
        ui.push_id(key, |ui| {
            if key == "PresentMode" {
                ui.horizontal_wrapped(|ui| {
                    ui.label(label);
                    ui.selectable_value(value, 0, l("In game frames", "В кадрах игры"));
                    ui.selectable_value(value, 1, l("Own presentation", "Отдельный вывод"));
                });
            } else if matches!(key, "CleanWarp" | "PerfOverlayLevel") {
                let options = if warp {
                    [
                        l("Off", "Выкл."),
                        l("Auto", "Авто"),
                        l("Prefer small turns", "Малые повороты"),
                    ]
                } else {
                    [
                        l("Minimal", "Кратко"),
                        l("Standard", "Обычно"),
                        l("Full", "Подробно"),
                    ]
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(label);
                    for (i, s) in options.iter().enumerate() {
                        ui.selectable_value(value, i as i32, *s);
                    }
                });
            } else if field.max == 1 {
                let mut checked = *value != 0;
                if ui.checkbox(&mut checked, label).changed() {
                    *value = i32::from(checked);
                }
            } else {
                ui.add(egui::Slider::new(value, field.min..=field.max).text(label));
                if key == "LatencyReduction" && !own {
                    ui.label(
                        RichText::new(l(
                            "With DLSS Frame Generation this slider has no effect in this mode.",
                            "В этом режиме с генерацией DLSS ползунок не влияет на задержку.",
                        ))
                        .font(t::plex(12.))
                        .color(t::TEXT_OFF),
                    );
                }
            }
        });
    }
    ui.separator();
    ui.collapsing(
        l("Compatibility notes", "Заметки о совместимости"),
        |ui| {
            ui.label(l(
                "Saved locally in the app for this game and mod.",
                "Заметка запоминается в приложении для этой игры и мода.",
            ));
            let note = settings
                .compatibility
                .entry(format!("{} · {}", p.exe.display(), p.backend.label()))
                .or_default();
            ui.add(
                egui::TextEdit::multiline(note)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY)
                    .char_limit(600),
            );
        },
    );
    ui.horizontal_wrapped(|ui| {
        let id = p.id();
        if ui
            .button(l("Remember preset", "Запомнить профиль"))
            .clicked()
        {
            settings.profiles.insert(id.clone(), p.values.clone());
            p.message = l(
                "Preset saved in the app for this game and mod.",
                "Профиль сохранён в приложении для этой игры и мода.",
            )
            .into();
        }
        if let Some(preset) = settings.profiles.get(&id) {
            if ui.button(l("Load preset", "Загрузить профиль")).clicked() {
                p.apply(preset);
                p.message.clear();
            }
        }
        if p.backup && ui.button(l("Restore backup", "Вернуть копию")).clicked() {
            p.message = match p.save(true) {
                Ok(()) => l("Restored previous INI.", "Предыдущий INI восстановлен.").into(),
                Err(e) => format!("{e:#}"),
            };
        }
    });
}
