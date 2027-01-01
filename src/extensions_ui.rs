//! Окно расширений: отдельное меню поверх размытого браузера, по стилю и физике
//! идентичное «Параметрам». Открывается по `Ctrl + .`.
//!
//! Разделы слева: Все, Включённые, Отключённые + живой поиск по названию, описанию и ID.
//! Справа: кнопка добавления распакованного Chromium-расширения из папки, список
//! установленных расширений с переключателем вкл/выкл и удалением в два клика.

use std::time::Duration;

use glyphon::FontSystem;

use crate::extensions::{Extension, ExtensionsState};
use crate::gfx::{Quad, Text};
use crate::i18n::{self, Lang};
use crate::panel::{ChromeCfg, Font, ICON_CLEAR, MenuKind, Panel, Place, Q, R, SIDE, TL, anim_id, norm, vcut};
use crate::theme::{self, Rgba, mix, with_alpha};

const SECTION_COUNT: usize = 3;

fn section_titles(lang: Lang) -> [&'static str; SECTION_COUNT] {
    lang.pick(["Все", "Включённые", "Отключённые"], ["All", "Enabled", "Disabled"])
}

const ICON_ADD: &str = "\u{E710}";
const ICON_TRASH: &str = "\u{E74D}";
const ROW_H: f32 = 68.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExtHit {
    None,
    /// Мимо панели — закрыть
    Outside,
    /// По панели, но не по элементу
    Panel,
    Section(usize),
    SwitchMenu(MenuKind),
    SearchBox,
    ClearSearch,
    /// Кнопка «Добавить из папки»
    AddFolder,
    /// Крестик плашки уведомления
    CloseNotice,
    /// Переключатель вкл/выкл (индекс в `ExtensionsState::items`)
    Toggle(usize),
    /// Кнопка удаления (индекс в `ExtensionsState::items`)
    Remove(usize),
}

impl ExtHit {
    pub fn clickable(self) -> bool {
        !matches!(self, ExtHit::None | ExtHit::Outside | ExtHit::Panel)
    }
}

/// Стабильный 24-битный ключ для анимаций конкретного расширения
fn ext_key(id: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in id.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    (h ^ (h >> 24) ^ (h >> 48)) & 0xFF_FFFF
}

fn matches_query(ext: &Extension, words: &[String], lang: Lang) -> bool {
    let status = if ext.enabled {
        lang.pick("включено включенные", "enabled")
    } else {
        lang.pick("отключено отключенные выключено", "disabled")
    };
    let hay = norm(&format!(
        "{} {} {} {} {}",
        ext.name,
        ext.description.as_deref().unwrap_or(""),
        ext.version.as_deref().unwrap_or(""),
        ext.id,
        status,
    ));
    words.iter().all(|w| hay.contains(w.as_str()))
}

pub struct ExtensionsUi {
    p: Panel<ExtHit>,
    /// ID расширения, ожидающего второго клика для подтверждения удаления
    pub confirm_remove: Option<String>,
}

impl ExtensionsUi {
    pub fn new() -> Self {
        Self { p: Panel::new(ExtHit::None), confirm_remove: None }
    }

    pub fn is_open(&self) -> bool {
        self.p.open
    }

    pub fn section(&self) -> usize {
        self.p.section
    }

    pub fn hover(&self) -> ExtHit {
        self.p.hover
    }

    pub fn set_hover(&mut self, h: ExtHit) {
        self.p.hover = h;
    }

    pub fn set_pressed(&mut self, h: Option<ExtHit>) {
        self.p.pressed = h;
    }

    pub fn take_pressed(&mut self) -> Option<ExtHit> {
        self.p.pressed.take()
    }

    pub fn blur(&self) -> f32 {
        self.p.blur()
    }

    pub fn alpha(&self) -> f32 {
        self.p.alpha()
    }

    pub fn show_value(&self) -> f32 {
        self.p.show_value()
    }

    pub fn dim(&self) -> Rgba {
        self.p.dim()
    }

    pub fn finished_closing(&self) -> bool {
        self.p.finished_closing()
    }

    pub fn set_max_height(&mut self, max_h: f32) {
        self.p.set_max_height(max_h);
    }

    pub fn snap_closed(&mut self) {
        self.p.snap_closed();
        self.confirm_remove = None;
    }

    pub fn open(&mut self, remember: Duration, from_show: Option<f32>) {
        self.p.open(remember, from_show, ExtHit::None);
        self.confirm_remove = None;
    }

    pub fn close(&mut self) {
        self.p.close(ExtHit::None);
        self.confirm_remove = None;
    }

    pub fn select_section(&mut self, i: usize) {
        self.confirm_remove = None;
        self.p.select_section(i, SECTION_COUNT);
    }

    pub fn query(&self) -> &str {
        self.p.query()
    }

    pub fn set_query(&mut self, q: &str) {
        self.confirm_remove = None;
        self.p.set_query(q);
    }

    pub fn type_text(&mut self, text: &str) {
        self.confirm_remove = None;
        self.p.type_text(text);
    }

    pub fn backspace(&mut self, word: bool) {
        self.confirm_remove = None;
        self.p.backspace(word);
    }

    pub fn scroll_by(&mut self, d: f32) {
        self.p.scroll_by(d);
    }

    pub fn scroll_at(&mut self, p: (f32, f32), d: f32) -> bool {
        self.p.scroll_at(p, d)
    }

    pub fn hit(&self, p: (f32, f32)) -> ExtHit {
        self.p.hit(p, ExtHit::None)
    }

    /// Шаг анимаций и раскладка кадра. Возвращает true, если нужен ещё кадр.
    pub fn update(
        &mut self,
        fs: &mut FontSystem,
        scale: f32,
        dt: f32,
        ext: &ExtensionsState,
        lang: Lang,
        win: (f32, f32),
    ) -> bool {
        if !self.p.begin_frame(scale, dt, win) {
            return self.p.busy;
        }
        // Если расширение уже исчезло из списка — сбрасываем подтверждение
        if let Some(cid) = &self.confirm_remove
            && !ext.items.iter().any(|e| &e.id == cid)
        {
            self.confirm_remove = None;
        }

        let (n_all, n_on, n_off) = ext.counts();
        let badges = [n_all, n_on, n_off];

        // Заранее считаем ширину кнопки в шапке, чтобы заголовок раздела не заехал под неё
        let mw = (win.0 - 48.0).clamp(320.0, 820.0);
        let mx = (win.0 - mw) * 0.5;
        let cw = mw - SIDE - 56.0;
        let right = mx + SIDE + 30.0 + cw;
        let add_enabled = ext.unsupported.is_none() && !ext.picking;
        let add_text = if ext.picking {
            lang.pick("Выбор папки…", "Choosing folder…")
        } else if cw >= 360.0 {
            lang.pick("Добавить из папки", "Add from folder")
        } else {
            lang.pick("Добавить", "Add")
        };
        let add_lab = self.p.label(fs, add_text, 12.5, false);
        let add_icon = self.p.label_of(fs, ICON_ADD, 11.0, Font::Icon);
        let icon_gap = if ext.picking { 0.0 } else { 18.0 };
        let add_w = (self.p.text_w(add_lab) + icon_gap + 24.0).min(cw * 0.58);
        let add_x = right - add_w;

        let sections = section_titles(lang);
        let hint = MenuKind::Extensions.close_hint(lang);
        let cfg = ChromeCfg {
            current: MenuKind::Extensions,
            lang,
            title: lang.pick("Расширения", "Extensions"),
            search_placeholder: lang.pick("Поиск расширений", "Search extensions"),
            search_results_title: i18n::search_results_title(lang),
            sections: &sections,
            badges: Some(&badges),
            hint: &hint,
            outside: ExtHit::Outside,
            panel: ExtHit::Panel,
            search_box: ExtHit::SearchBox,
            clear_search: ExtHit::ClearSearch,
            section_hit: ExtHit::Section,
            switch_hit: ExtHit::SwitchMenu,
        };
        let (mut l, g) = self.p.draw_chrome(fs, dt, &cfg, Some(add_x - 12.0));
        let fa = |c: Rgba| with_alpha(c, g.fade);

        // ── Кнопка «+ Добавить из папки» в шапке ──
        {
            let bh = 30.0;
            let by = g.my + 34.0 - bh * 0.5 + g.dy;
            let br: R = [add_x, by, add_w, bh];
            let ba = l.pin(g.rg, TL, br[0], br[1]);
            let b_br = l.pin(g.rg, ba, g.right, br[1] + bh);
            let bplace = Place::new(br, ba).far(b_br, b_br);
            let hv = if add_enabled { self.p.hover_anim(anim_id(10, 0, 0), ExtHit::AddFolder, dt) } else { 0.0 };
            let (bg, border, tc) = if add_enabled {
                (
                    mix(with_alpha(theme::ACCENT_DIM, 0.55), with_alpha(theme::ACCENT_DIM, 0.90), hv),
                    mix(with_alpha(theme::ACCENT, 0.35), with_alpha(theme::ACCENT, 0.70), hv),
                    mix(theme::TEXT, [1.0, 1.0, 1.0, 1.0], hv * 0.4),
                )
            } else {
                (theme::FIELD_BG, with_alpha(theme::ACCENT_DIM, 0.25), theme::TEXT_FAINT)
            };
            l.quad(Q::new(bplace, fa(bg), 8.0).border(1.0, fa(border)));
            let mid = by + bh * 0.5;
            if ext.picking {
                l.text(add_lab, ba, (add_x + add_w * 0.5, mid), 0.5, bplace, fa(tc));
            } else {
                l.text(add_icon, ba, (add_x + 12.0, mid), 0.0, bplace, fa(mix(theme::ACCENT, [1.0; 4], hv * 0.35)));
                l.text(add_lab, ba, (add_x + 29.0, mid), 0.0, bplace, fa(tc));
            }
            if add_enabled {
                l.hit(br, ExtHit::AddFolder);
            }
        }

        // ── Необязательная плашка уведомления / ошибки ──
        let mut list_top = g.my + 58.0;
        if let Some((msg, is_err)) = &ext.notice {
            let nh = 34.0;
            let ny = g.my + 58.0 + g.dy;
            let nr: R = [g.cx, ny, g.cw, nh];
            let na = l.pin(g.ca, TL, nr[0], nr[1]);
            let n_br = l.pin(g.rg, na, g.right, nr[1] + nh);
            let nplace = Place::new(nr, na).far(n_br, n_br);
            let (bg, border, tc) = if *is_err {
                (with_alpha(theme::CLOSE_RED, 0.16), with_alpha(theme::CLOSE_RED, 0.48), [1.0, 0.78, 0.80, 1.0])
            } else {
                (with_alpha(theme::ACCENT_DIM, 0.34), with_alpha(theme::ACCENT, 0.42), theme::TEXT)
            };
            l.quad(Q::new(nplace, fa(bg), 8.0).border(1.0, fa(border)));
            let text_clip = Place::new([g.cx + 12.0, ny, (g.cw - 44.0).max(40.0), nh], na).far(n_br, n_br);
            let ml = self.p.label(fs, msg, 12.0, false);
            l.text(ml, na, (g.cx + 12.0, ny + nh * 0.5), 0.0, text_clip, fa(tc));

            let cr: R = [g.right - 28.0, ny + 5.0, 24.0, 24.0];
            let ca = l.pin(g.rg, na, cr[0], cr[1]);
            let hv = self.p.hover_anim(anim_id(11, 0, 0), ExtHit::CloseNotice, dt);
            if hv > 0.001 {
                l.quad(Q::new(Place::new(cr, ca), fa(with_alpha(theme::HOVER, hv * 1.5)), 6.0));
            }
            let x = self.p.label_of(fs, ICON_CLEAR, 9.0, Font::Icon);
            l.text(x, ca, (cr[0] + 12.0, cr[1] + 12.0), 0.5, Place::new(cr, ca), fa(mix(theme::TEXT_DIM, theme::TEXT, hv)));
            l.hit(cr, ExtHit::CloseNotice);

            list_top = g.my + 100.0;
        }

        // ── Фильтрация списка ──
        let searching = self.p.searching();
        let indices: Vec<usize> = if searching {
            let words: Vec<String> = norm(self.p.query()).split_whitespace().map(String::from).collect();
            ext.items.iter().enumerate().filter(|(_, e)| matches_query(e, &words, lang)).map(|(i, _)| i).collect()
        } else {
            ext.items
                .iter()
                .enumerate()
                .filter(|(_, e)| match self.p.section {
                    1 => e.enabled,
                    2 => !e.enabled,
                    _ => true,
                })
                .map(|(i, _)| i)
                .collect()
        };

        let n = indices.len();
        let total = n as f32 * ROW_H;
        let lg = self.p.setup_list(&mut l, &g, list_top, total, dt);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);

        if n == 0 {
            let (head, sub): (String, Option<String>) = if let Some(reason) = &ext.unsupported {
                (lang.pick("Расширения недоступны", "Extensions unavailable").into(), Some(reason.clone()))
            } else if ext.loading {
                (lang.pick("Загрузка списка расширений…", "Loading extensions…").into(), None)
            } else if searching {
                (i18n::no_results(lang, self.p.query().trim()), None)
            } else {
                match self.p.section {
                    1 => (
                        lang.pick("Нет включённых расширений", "No enabled extensions").into(),
                        Some(
                            if ext.items.is_empty() {
                                lang.pick(
                                    "Добавьте распакованное расширение кнопкой «Добавить из папки»",
                                    "Add an unpacked extension using \"Add from folder\"",
                                )
                            } else {
                                lang.pick(
                                    "Включите нужное расширение в разделе «Все» или «Отключённые»",
                                    "Enable an extension in \"All\" or \"Disabled\"",
                                )
                            }
                            .into(),
                        ),
                    ),
                    2 => (
                        lang.pick("Нет отключённых расширений", "No disabled extensions").into(),
                        Some(
                            if ext.items.is_empty() {
                                lang.pick(
                                    "Расширений пока нет — добавьте их кнопкой справа вверху",
                                    "No extensions yet — add one with the button at the top right",
                                )
                            } else {
                                lang.pick(
                                    "Все установленные расширения сейчас активны",
                                    "All installed extensions are currently enabled",
                                )
                            }
                            .into(),
                        ),
                    ),
                    _ => (
                        lang.pick("Расширений пока нет", "No extensions yet").into(),
                        Some(
                            lang.pick(
                                "Нажмите «Добавить из папки» и выберите расширение с manifest.json",
                                "Click \"Add from folder\" and select a folder with manifest.json",
                            )
                            .into(),
                        ),
                    ),
                }
            };
            let hl = self.p.label(fs, &head, 13.5, false);
            l.text(hl, lg.l_origin, (g.cx, lg.first_y + 22.0 + g.dy), 0.0, lg.clip, fa(theme::TEXT_DIM));
            if let Some(sub) = sub {
                let sl = self.p.label(fs, &sub, 12.0, false);
                l.text(sl, lg.l_origin, (g.cx, lg.first_y + 44.0 + g.dy), 0.0, lg.clip, fa(theme::TEXT_FAINT));
            }
        }

        let mut y = lg.first_y + g.dy - self.p.scroll.value;
        let mut prev: Option<usize> = None;
        for (ri, idx) in indices.into_iter().enumerate() {
            if y >= lg.bottom {
                break;
            }
            if y + ROW_H <= lg.top {
                y += ROW_H;
                continue;
            }
            let item = &ext.items[idx];
            let key = ext_key(&item.id);
            let mid = y + ROW_H * 0.5;
            let ra = l.pin(g.ca, prev.unwrap_or(lg.l_top), g.cx, y);
            let rr = l.pin(g.rg, ra, g.right, y);
            prev = Some(ra);

            if ri + 1 < n {
                l.quad(fill(Place::new([g.cx, y + ROW_H - 0.5, g.cw, 1.0], ra).far_x(rr), fa([1.0, 1.0, 1.0, 0.05]), 0.0));
            }

            // ── Кнопка удаления (корзина → подтверждение «Удалить?») ──
            let confirming = self.confirm_remove.as_deref() == Some(item.id.as_str());
            let rm_hit = ExtHit::Remove(idx);
            let rm_hv = self.p.hover_anim(anim_id(13, key, confirming as u64), rm_hit, dt);
            let rm_x = if confirming {
                let cl = self.p.label(fs, lang.pick("Удалить?", "Remove?"), 12.0, false);
                let rw = self.p.text_w(cl) + 20.0;
                let rh = 28.0;
                let rx = g.right - rw;
                let ry = mid - rh * 0.5;
                let r_a = l.pin(rr, ra, rx, ry);
                let r_br = l.pin(rr, r_a, g.right, ry + rh);
                let bg = mix(with_alpha(theme::CLOSE_RED, 0.78), theme::CLOSE_RED, rm_hv);
                l.quad(fill(Place::new([rx, ry, rw, rh], r_a).far(r_br, r_br), fa(bg), 7.0).border(1.0, fa([1.0, 0.55, 0.60, 0.55])));
                l.text(cl, r_a, (rx + rw * 0.5, mid), 0.5, lg.clip, fa([1.0; 4]));
                l.hit(cut([rx, ry, rw, rh]), rm_hit);
                rx
            } else {
                let b = 30.0;
                let rx = g.right - b;
                let ry = mid - b * 0.5;
                let r_a = l.pin(rr, ra, rx, ry);
                if rm_hv > 0.001 {
                    l.quad(fill(Place::new([rx, ry, b, b], r_a), fa(with_alpha(theme::CLOSE_RED, 0.22 * rm_hv)), 8.0));
                }
                let tr = self.p.label_of(fs, ICON_TRASH, 13.0, Font::Icon);
                let c = mix(theme::TEXT_DIM, [1.0, 0.52, 0.58, 1.0], rm_hv);
                l.text(tr, r_a, (rx + b * 0.5, mid), 0.5, lg.clip, fa(c));
                l.hit(cut([rx, ry, b, b]), rm_hit);
                rx
            };

            // ── Переключатель вкл/выкл ──
            let toggle_right = rm_x - 12.0;
            let toggle_hit = ExtHit::Toggle(idx);
            let toggle_hit_r = cut([toggle_right - 48.0, mid - 18.0, 54.0, 36.0]);
            self.p.draw_toggle(&mut l, 12, key, item.enabled, toggle_hit, toggle_hit_r, toggle_right, mid, ra, rr, lg.vc, g.fade, dt);

            // ── Название и подпись (обрезаем до переключателя, чтобы не налезали) ──
            let text_w = (toggle_right - 42.0 - 16.0 - g.cx).max(80.0);
            let text_clip = Place::new([g.cx, lg.top, text_w, lg.bottom - lg.top], lg.l_origin).far_y(lg.l_bot);
            let title_c = if item.enabled { theme::TEXT } else { mix(theme::TEXT_DIM, theme::TEXT, 0.45) };
            let tl = self.p.label(fs, &item.name, 13.5, false);
            let sub_text = if searching {
                let st = if item.enabled {
                    lang.pick("Включено", "Enabled")
                } else {
                    lang.pick("Отключено", "Disabled")
                };
                format!("{st} · {}", item.subtitle())
            } else {
                item.subtitle()
            };
            let sl = self.p.label(fs, &sub_text, 12.0, false);
            l.text(tl, ra, (g.cx, mid - 10.0), 0.0, text_clip, fa(title_c));
            l.text(sl, ra, (g.cx, mid + 11.0), 0.0, text_clip, fa(theme::TEXT_DIM));

            y += ROW_H;
        }

        self.p.draw_scrollbar(&mut l, &g, &lg);
        self.p.finish_frame(l)
    }

    pub fn build<'a>(&'a self, bg: &mut Vec<Quad>, texts: &mut Vec<Text<'a>>) -> [u32; 4] {
        self.p.build(bg, texts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::RawExtension;
    use crate::gfx;

    #[test]
    fn renders_and_hits_controls() {
        let mut fs = gfx::make_font_system();
        let mut ui = ExtensionsUi::new();
        ui.open(Duration::from_secs(60), Some(1.0));
        let max_side_w = SIDE - 48.0;

        for lang in Lang::ALL {
            for name in section_titles(lang) {
                let lab = ui.p.label(&mut fs, name, 13.5, false);
                let w = ui.p.text_w(lab);
                assert!(w <= max_side_w, "section title {name:?} ({lang:?}) too wide: {w:.1}");
            }

            let mut ext = ExtensionsState::new(lang);
            ext.apply_loaded(vec![
                RawExtension { id: "ext1".into(), name: "Ad Blocker".into(), enabled: true },
                RawExtension { id: "ext2".into(), name: "Dark Theme".into(), enabled: false },
            ]);
            ui.update(&mut fs, 1.0, 0.016, &ext, lang, (1280.0, 800.0));
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            let bounds = ui.build(&mut bg, &mut texts);
            assert!(bounds[2] > 0 && bounds[3] > 0);
            assert!(!bg.is_empty());
            assert!(!texts.is_empty());
            // Поиск по статусу расширения работает на выбранном языке
            let enabled_ext = &ext.items[0];
            let disabled_ext = &ext.items[1];
            assert!(matches_query(enabled_ext, &[lang.pick("включено", "enabled").into()], lang));
            assert!(!matches_query(disabled_ext, &[lang.pick("включено", "enabled").into()], lang));
            assert!(matches_query(disabled_ext, &[lang.pick("отключено", "disabled").into()], lang));
            assert!(!matches_query(enabled_ext, &[lang.pick("отключено", "disabled").into()], lang));

            // Клик вне панели закрывает меню
            assert_eq!(ui.hit((10.0, 10.0)), ExtHit::Outside);
            // Центр панели попадает в панель
            assert_ne!(ui.hit((640.0, 400.0)), ExtHit::Outside);
            assert_ne!(ui.hit((640.0, 400.0)), ExtHit::None);
            // В боковой колонке доступны переходы в остальные модальные окна
            let mut switched = Vec::new();
            for y in (450..660).step_by(4) {
                if let ExtHit::SwitchMenu(k) = ui.hit((300.0, y as f32))
                    && !switched.contains(&k)
                {
                    switched.push(k);
                }
            }
            assert_eq!(
                switched,
                vec![
                    MenuKind::Settings,
                    MenuKind::History,
                    MenuKind::Downloads,
                    MenuKind::Passwords,
                    MenuKind::Cookies
                ]
            );
        }
    }
}
