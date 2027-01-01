//! Окно менеджера паролей: модальная панель поверх размытого браузера,
//! по стилю, физике и пиксельной привязке единая с «Параметрами» и «Расширениями».
//! Открывается по `Ctrl + /` или кнопкой ключа на панели инструментов.

use std::path::PathBuf;
use std::time::Duration;

use glyphon::FontSystem;

use crate::crypto::{self, SecretString, Strength, VaultAuth, assess_password};
use crate::gfx::{Quad, Text};
use crate::i18n::{self, Lang};
use crate::panel::{
    ChromeCfg, ChromeGeom, Font, ICON_CLEAR, Lay, ListGeom, MenuKind, Panel, Place, Q, R, SIDE, TL, anim_id,
    norm, vcut,
};
use crate::passwords::{MatchKind, PasswordStore, VaultEntry, VaultStatus, match_entry_to_page};
use crate::theme::{self, Rgba, mix, with_alpha};
use crate::win_hello::HelloAvailability;

const SECTION_COUNT: usize = 5;

fn section_titles(lang: Lang) -> [&'static str; SECTION_COUNT] {
    lang.pick(
        ["Все пароли", "Этот сайт", "Генератор", "Безопасность", "Импорт и экспорт"],
        ["All passwords", "This site", "Generator", "Security", "Import & export"],
    )
}

const ICON_ADD: &str = "\u{E710}";
const ICON_LOCK: &str = "\u{E72E}";
const ICON_KEY: &str = "\u{E8D7}";
const ICON_COPY: &str = "\u{E8C8}";
const ICON_EYE: &str = "\u{E7B3}";
const ICON_EDIT: &str = "\u{E70F}";
const ICON_TRASH: &str = "\u{E74D}";
const ICON_REFRESH: &str = "\u{E72C}";
const ICON_IMPORT: &str = "\u{E896}";
const ICON_EXPORT: &str = "\u{E898}";
const ICON_WARN: &str = "\u{E7BA}";

const ROW_H: f32 = 68.0;
const CARD_BG: Rgba = [1.0, 1.0, 1.0, 0.028];
const CARD_BORDER: Rgba = [1.0, 1.0, 1.0, 0.06];
const DIVIDER: Rgba = [1.0, 1.0, 1.0, 0.05];
const GOOD_GREEN: Rgba = [0.40, 0.84, 0.58, 1.0];
const WARN_AMBER: Rgba = [0.95, 0.74, 0.34, 1.0];
const ERR_RED: Rgba = [0.96, 0.42, 0.48, 1.0];
const INPUT_MAX: usize = 256;

/// Активное текстовое поле внутри окна менеджера паролей.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputTarget {
    Search,
    SetupPass,
    SetupConfirm,
    UnlockPass,
    EditTitle,
    EditUrl,
    EditUser,
    EditPass,
    EditNotes,
    ExportPass,
    ExportConfirm,
    ImportPass,
    ChangePass,
    ChangeConfirm,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PmHit {
    None,
    Outside,
    Panel,
    Section(usize),
    SwitchMenu(MenuKind),
    SearchBox,
    ClearSearch,
    CloseNotice,
    // Шапка
    AddNew,
    LockNow,
    EditCancel,
    // Текстовые поля и глазики
    Input(InputTarget),
    ToggleMask(InputTarget),
    // Создание / Разблокировка
    SubmitSetup,
    SubmitSetupWinHello,
    ToggleSetupPasswordMode,
    SubmitUnlock,
    SubmitUnlockWinHello,
    RecheckWinHello,
    SubmitRecoverToPassword,
    // Записи списка
    FillEntry(u64),
    CopyUser(u64),
    CopyPass(u64),
    RevealEntry(u64),
    EditEntry(u64),
    DeleteEntry(u64),
    // Форма добавления/редактирования
    EditGeneratePass,
    EditSave,
    // Генератор
    GenCopy,
    GenRefresh,
    GenLenStep(i32),
    GenToggleUpper,
    GenToggleLower,
    GenToggleDigits,
    GenToggleSymbols,
    // Безопасность
    ToggleChangeMaster,
    SubmitChangeMaster,
    CancelChangeMaster,
    SwitchToWinHello,
    // Импорт и экспорт
    ExportEncrypted,
    PickEncryptedImport,
    SubmitEncryptedImport,
    ImportBrowserCsv,
}

impl PmHit {
    pub fn clickable(self) -> bool {
        !matches!(self, PmHit::None | PmHit::Outside | PmHit::Panel)
    }

    pub fn is_text_input(self) -> bool {
        matches!(self, PmHit::SearchBox | PmHit::Input(_))
    }
}

/// Действие высокого уровня, которое `main.rs` исполняет после клика/Enter в `PasswordsUi`.
#[derive(Clone, Debug)]
pub enum PmAction {
    None,
    CreateVault(SecretString),
    CreateVaultWinHello,
    UnlockVault(SecretString),
    UnlockVaultWinHello,
    RecheckWinHello,
    RecoverToPassword(SecretString),
    LockVault,
    SaveEntry {
        edit_id: Option<u64>,
        title: String,
        url: String,
        username: String,
        password: SecretString,
        notes: String,
    },
    DeleteEntry(u64),
    FillEntry(u64),
    CopyUsername(u64),
    CopyPassword(u64),
    CopyGenerated,
    Regenerate,
    ChangeGenLength(i32),
    ToggleGenOption(u8),
    ChangeMasterPassword(SecretString),
    SwitchToWinHello,
    StartExportEncrypted(SecretString),
    PickImportFile,
    StartImportEncrypted {
        path: PathBuf,
        password: SecretString,
    },
    StartImportBrowserCsv,
    ClearNotice,
    SetError(String),
    SwitchMenu(MenuKind),
}

/// Состояние формы добавления/редактирования записи.
#[derive(Default)]
pub struct EditForm {
    pub active: bool,
    pub edit_id: Option<u64>,
    pub title: String,
    pub url: String,
    pub username: String,
    pub password: SecretString,
    pub notes: String,
    pub show_pass: bool,
}

impl EditForm {
    pub fn clear(&mut self) {
        self.active = false;
        self.edit_id = None;
        self.title.clear();
        self.url.clear();
        self.username.clear();
        self.password.clear();
        self.notes.clear();
        self.show_pass = false;
    }
}

pub struct PasswordsUi {
    p: Panel<PmHit>,
    pub focus: InputTarget,
    /// ID записи с раскрытым паролем в списке
    pub revealed_id: Option<u64>,
    /// ID записи, ожидающей второго клика для подтверждения удаления
    pub confirm_delete: Option<u64>,
    // Поля создания / разблокировки
    pub setup_use_password: bool,
    pub setup_pass: SecretString,
    pub setup_confirm: SecretString,
    pub setup_show: bool,
    pub unlock_pass: SecretString,
    pub unlock_show: bool,
    // Форма добавления/редактирования записи
    pub edit: EditForm,
    // Смена мастер-пароля
    pub changing_master: bool,
    pub change_pass: SecretString,
    pub change_confirm: SecretString,
    pub change_show: bool,
    // Экспорт и импорт с паролем
    pub export_pass: SecretString,
    pub export_confirm: SecretString,
    pub export_show: bool,
    pub import_path: Option<PathBuf>,
    pub import_pass: SecretString,
    pub import_show: bool,
    /// Временная цель, чтобы знать, был ли выбранный файл для CSV или зашифрованного `.vpm`
    pub pending_import_kind: Option<ImportPickKind>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImportPickKind {
    Encrypted,
    Csv,
}

impl PasswordsUi {
    pub fn new() -> Self {
        Self {
            p: Panel::new(PmHit::None),
            focus: InputTarget::Search,
            revealed_id: None,
            confirm_delete: None,
            setup_use_password: false,
            setup_pass: SecretString::default(),
            setup_confirm: SecretString::default(),
            setup_show: false,
            unlock_pass: SecretString::default(),
            unlock_show: false,
            edit: EditForm::default(),
            changing_master: false,
            change_pass: SecretString::default(),
            change_confirm: SecretString::default(),
            change_show: false,
            export_pass: SecretString::default(),
            export_confirm: SecretString::default(),
            export_show: false,
            import_path: None,
            import_pass: SecretString::default(),
            import_show: false,
            pending_import_kind: None,
        }
    }

    /// Затирает все чувствительные поля форм и кэш строк рендерера.
    pub fn clear_secrets(&mut self) {
        self.setup_use_password = false;
        self.setup_pass.clear();
        self.setup_confirm.clear();
        self.setup_show = false;
        self.unlock_pass.clear();
        self.unlock_show = false;
        self.edit.clear();
        self.changing_master = false;
        self.change_pass.clear();
        self.change_confirm.clear();
        self.change_show = false;
        self.export_pass.clear();
        self.export_confirm.clear();
        self.export_show = false;
        self.import_pass.clear();
        self.import_show = false;
        self.revealed_id = None;
        self.confirm_delete = None;
        self.p.clear_labels();
    }

    pub fn on_lock(&mut self) {
        self.clear_secrets();
        self.import_path = None;
        self.focus = InputTarget::UnlockPass;
    }

    pub fn is_open(&self) -> bool {
        self.p.open
    }

    pub fn section(&self) -> usize {
        self.p.section
    }

    pub fn hover(&self) -> PmHit {
        self.p.hover
    }

    pub fn set_hover(&mut self, h: PmHit) {
        self.p.hover = h;
    }

    pub fn set_pressed(&mut self, h: Option<PmHit>) {
        self.p.pressed = h;
    }

    pub fn take_pressed(&mut self) -> Option<PmHit> {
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
        self.clear_secrets();
        self.p.snap_closed();
    }

    pub fn open(&mut self, store: &PasswordStore, has_site_matches: bool, remember: Duration, from_show: Option<f32>) {
        self.clear_secrets();
        self.p.open(remember, from_show, PmHit::None);
        match store.status {
            VaultStatus::NotCreated => {
                self.p.section = 0;
                self.focus = InputTarget::SetupPass;
            }
            VaultStatus::Locked => {
                self.p.section = 0;
                self.focus = if store.vault_auth == VaultAuth::WindowsHello
                    && store.win_hello == HelloAvailability::Unavailable
                {
                    InputTarget::SetupPass
                } else {
                    InputTarget::UnlockPass
                };
            }
            VaultStatus::Unlocked => {
                if has_site_matches && self.p.section == 0 {
                    self.p.section = 1; // «Этот сайт» для быстрого автозаполнения в 1 клик
                }
                self.focus = InputTarget::Search;
            }
        }
    }

    /// Показывает, есть ли на текущем экране активное текстовое поле (чтобы случайный ввод не копился в скрытых полях).
    pub fn accepts_text_input(&self, store: &PasswordStore) -> bool {
        match store.status {
            VaultStatus::NotCreated => self.setup_use_password || store.win_hello == HelloAvailability::Unavailable,
            VaultStatus::Locked => {
                store.vault_auth == VaultAuth::MasterPassword || store.win_hello == HelloAvailability::Unavailable
            }
            VaultStatus::Unlocked => true,
        }
    }

    pub fn close(&mut self) {
        self.p.close(PmHit::None);
        self.revealed_id = None;
        self.confirm_delete = None;
    }

    pub fn select_section(&mut self, i: usize) {
        self.edit.clear();
        self.changing_master = false;
        self.change_pass.clear();
        self.change_confirm.clear();
        self.revealed_id = None;
        self.confirm_delete = None;
        self.p.select_section(i, SECTION_COUNT);
        self.focus = match self.p.section {
            4 => InputTarget::ExportPass,
            _ => InputTarget::Search,
        };
    }

    pub fn start_add(&mut self, active_url: &str) {
        self.edit.clear();
        self.edit.active = true;
        if let Some(canon) = crate::passwords::canonical_origin_url(active_url) {
            self.edit.url = canon;
            if let Some(host) = crate::passwords::host_from_url(active_url) {
                self.edit.title = host;
            }
        }
        self.focus = if self.edit.title.is_empty() { InputTarget::EditTitle } else { InputTarget::EditUser };
        self.p.refade();
    }

    pub fn start_edit(&mut self, entry: &VaultEntry) {
        self.edit.clear();
        self.edit.active = true;
        self.edit.edit_id = Some(entry.id);
        self.edit.title = entry.title.clone();
        self.edit.url = entry.url.clone();
        self.edit.username = entry.username.clone();
        self.edit.password = entry.password.clone();
        self.edit.notes = entry.notes.clone();
        self.focus = InputTarget::EditPass;
        self.p.refade();
    }

    pub fn query(&self) -> &str {
        self.p.query()
    }

    pub fn set_query(&mut self, q: &str) {
        self.confirm_delete = None;
        self.p.set_query(q);
    }

    pub fn scroll_by(&mut self, d: f32) {
        self.p.scroll_by(d);
    }

    pub fn scroll_at(&mut self, p: (f32, f32), d: f32) -> bool {
        self.p.scroll_at(p, d)
    }

    pub fn hit(&self, p: (f32, f32)) -> PmHit {
        self.p.hit(p, PmHit::None)
    }

    // ─────────── Ввод с клавиатуры в активное поле ───────────

    pub fn type_text(&mut self, text: &str) {
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return;
        }
        match self.focus {
            InputTarget::Search => {
                self.confirm_delete = None;
                self.p.type_text(&clean);
            }
            InputTarget::SetupPass => push_secret(&mut self.setup_pass, &clean),
            InputTarget::SetupConfirm => push_secret(&mut self.setup_confirm, &clean),
            InputTarget::UnlockPass => push_secret(&mut self.unlock_pass, &clean),
            InputTarget::EditTitle => push_plain(&mut self.edit.title, &clean),
            InputTarget::EditUrl => push_plain(&mut self.edit.url, &clean),
            InputTarget::EditUser => push_plain(&mut self.edit.username, &clean),
            InputTarget::EditPass => push_secret(&mut self.edit.password, &clean),
            InputTarget::EditNotes => push_plain(&mut self.edit.notes, &clean),
            InputTarget::ExportPass => push_secret(&mut self.export_pass, &clean),
            InputTarget::ExportConfirm => push_secret(&mut self.export_confirm, &clean),
            InputTarget::ImportPass => push_secret(&mut self.import_pass, &clean),
            InputTarget::ChangePass => push_secret(&mut self.change_pass, &clean),
            InputTarget::ChangeConfirm => push_secret(&mut self.change_confirm, &clean),
        }
    }

    pub fn backspace(&mut self, word: bool) {
        match self.focus {
            InputTarget::Search => {
                self.confirm_delete = None;
                self.p.backspace(word);
            }
            InputTarget::SetupPass => pop_secret(&mut self.setup_pass, word),
            InputTarget::SetupConfirm => pop_secret(&mut self.setup_confirm, word),
            InputTarget::UnlockPass => pop_secret(&mut self.unlock_pass, word),
            InputTarget::EditTitle => pop_plain(&mut self.edit.title, word),
            InputTarget::EditUrl => pop_plain(&mut self.edit.url, word),
            InputTarget::EditUser => pop_plain(&mut self.edit.username, word),
            InputTarget::EditPass => pop_secret(&mut self.edit.password, word),
            InputTarget::EditNotes => pop_plain(&mut self.edit.notes, word),
            InputTarget::ExportPass => pop_secret(&mut self.export_pass, word),
            InputTarget::ExportConfirm => pop_secret(&mut self.export_confirm, word),
            InputTarget::ImportPass => pop_secret(&mut self.import_pass, word),
            InputTarget::ChangePass => pop_secret(&mut self.change_pass, word),
            InputTarget::ChangeConfirm => pop_secret(&mut self.change_confirm, word),
        }
    }

    pub fn cycle_focus(&mut self, store: &PasswordStore, reverse: bool) {
        let list: &[InputTarget] = match store.status {
            VaultStatus::NotCreated => {
                if self.setup_use_password || store.win_hello == HelloAvailability::Unavailable {
                    &[InputTarget::SetupPass, InputTarget::SetupConfirm]
                } else {
                    &[]
                }
            }
            VaultStatus::Locked => match store.vault_auth {
                VaultAuth::MasterPassword => &[InputTarget::UnlockPass],
                VaultAuth::WindowsHello if store.win_hello == HelloAvailability::Unavailable => {
                    &[InputTarget::SetupPass, InputTarget::SetupConfirm]
                }
                VaultAuth::WindowsHello => &[],
            },
            VaultStatus::Unlocked if self.edit.active => &[
                InputTarget::EditTitle,
                InputTarget::EditUrl,
                InputTarget::EditUser,
                InputTarget::EditPass,
                InputTarget::EditNotes,
            ],
            VaultStatus::Unlocked if self.p.section == 3 && self.changing_master => {
                &[InputTarget::ChangePass, InputTarget::ChangeConfirm]
            }
            VaultStatus::Unlocked if self.p.section == 4 => &[
                InputTarget::ExportPass,
                InputTarget::ExportConfirm,
                InputTarget::ImportPass,
            ],
            VaultStatus::Unlocked => &[InputTarget::Search],
        };
        if list.is_empty() {
            return;
        }
        let pos = list.iter().position(|&t| t == self.focus);
        self.focus = match pos {
            Some(i) if reverse => list[(i + list.len() - 1) % list.len()],
            Some(i) => list[(i + 1) % list.len()],
            None => list[0],
        };
    }

    pub fn handle_escape(&mut self, status: VaultStatus) {
        if self.p.searching() && self.focus == InputTarget::Search {
            self.set_query("");
        } else if status == VaultStatus::Unlocked && self.edit.active {
            self.edit.clear();
            self.focus = InputTarget::Search;
            self.p.refade();
        } else if self.changing_master {
            self.changing_master = false;
            self.change_pass.clear();
            self.change_confirm.clear();
            self.focus = InputTarget::Search;
        } else if self.confirm_delete.is_some() {
            self.confirm_delete = None;
        } else {
            self.close();
        }
    }

    pub fn handle_enter(&mut self, store: &PasswordStore, lang: Lang) -> PmAction {
        if store.busy {
            return PmAction::None;
        }
        match store.status {
            VaultStatus::NotCreated => {
                if !self.setup_use_password && store.win_hello.is_available() {
                    return PmAction::CreateVaultWinHello;
                }
                if !self.setup_use_password && store.win_hello == HelloAvailability::Unknown {
                    return PmAction::None;
                }
                if self.focus == InputTarget::SetupPass && self.setup_confirm.is_empty() {
                    self.focus = InputTarget::SetupConfirm;
                    return PmAction::None;
                }
                self.submit_setup(lang)
            }
            VaultStatus::Locked => match store.vault_auth {
                VaultAuth::MasterPassword => self.submit_unlock(lang),
                VaultAuth::WindowsHello if store.win_hello == HelloAvailability::Unavailable => {
                    if self.focus == InputTarget::SetupPass && self.setup_confirm.is_empty() {
                        self.focus = InputTarget::SetupConfirm;
                        return PmAction::None;
                    }
                    self.submit_recover_to_password(lang)
                }
                VaultAuth::WindowsHello => {
                    if store.win_hello.is_available() {
                        PmAction::UnlockVaultWinHello
                    } else {
                        PmAction::None
                    }
                }
            },
            VaultStatus::Unlocked if self.edit.active => self.submit_edit(lang),
            VaultStatus::Unlocked if self.p.section == 3 && self.changing_master => {
                self.submit_change_master(lang)
            }
            VaultStatus::Unlocked if self.p.section == 4 => match self.focus {
                InputTarget::ExportPass | InputTarget::ExportConfirm => self.submit_export(lang),
                InputTarget::ImportPass => self.submit_import_encrypted(lang),
                _ => PmAction::None,
            },
            VaultStatus::Unlocked => PmAction::None,
        }
    }

    /// Обработка клика по элементу интерфейса.
    pub fn apply_hit(&mut self, hit: PmHit, store: &PasswordStore, active_url: &str, lang: Lang) -> PmAction {
        if store.busy && !matches!(hit, PmHit::CloseNotice | PmHit::SwitchMenu(_)) {
            return PmAction::None;
        }
        match hit {
            PmHit::SwitchMenu(kind) => PmAction::SwitchMenu(kind),
            PmHit::Section(i) => {
                if store.status == VaultStatus::Unlocked {
                    self.set_query("");
                    self.select_section(i);
                }
                PmAction::None
            }
            PmHit::SearchBox => {
                if store.status == VaultStatus::Unlocked {
                    self.focus = InputTarget::Search;
                }
                PmAction::None
            }
            PmHit::ClearSearch => {
                self.set_query("");
                self.focus = InputTarget::Search;
                PmAction::None
            }
            PmHit::CloseNotice => PmAction::ClearNotice,
            PmHit::AddNew => {
                self.start_add(active_url);
                PmAction::ClearNotice
            }
            PmHit::LockNow => PmAction::LockVault,
            PmHit::EditCancel => {
                self.edit.clear();
                self.focus = InputTarget::Search;
                self.p.refade();
                PmAction::None
            }
            PmHit::Input(target) => {
                self.focus = target;
                PmAction::None
            }
            PmHit::ToggleMask(target) => {
                match target {
                    InputTarget::SetupPass | InputTarget::SetupConfirm => self.setup_show = !self.setup_show,
                    InputTarget::UnlockPass => self.unlock_show = !self.unlock_show,
                    InputTarget::EditPass => self.edit.show_pass = !self.edit.show_pass,
                    InputTarget::ExportPass | InputTarget::ExportConfirm => self.export_show = !self.export_show,
                    InputTarget::ImportPass => self.import_show = !self.import_show,
                    InputTarget::ChangePass | InputTarget::ChangeConfirm => self.change_show = !self.change_show,
                    _ => {}
                }
                PmAction::None
            }
            PmHit::SubmitSetup => self.submit_setup(lang),
            PmHit::SubmitSetupWinHello => PmAction::CreateVaultWinHello,
            PmHit::ToggleSetupPasswordMode => {
                self.setup_use_password = !self.setup_use_password;
                self.setup_pass.clear();
                self.setup_confirm.clear();
                self.setup_show = false;
                self.focus = InputTarget::SetupPass;
                self.p.clear_labels();
                self.p.refade();
                PmAction::ClearNotice
            }
            PmHit::SubmitUnlock => self.submit_unlock(lang),
            PmHit::SubmitUnlockWinHello => PmAction::UnlockVaultWinHello,
            PmHit::RecheckWinHello => PmAction::RecheckWinHello,
            PmHit::SubmitRecoverToPassword => self.submit_recover_to_password(lang),
            PmHit::FillEntry(id) => PmAction::FillEntry(id),
            PmHit::CopyUser(id) => PmAction::CopyUsername(id),
            PmHit::CopyPass(id) => PmAction::CopyPassword(id),
            PmHit::RevealEntry(id) => {
                self.revealed_id = if self.revealed_id == Some(id) { None } else { Some(id) };
                if self.revealed_id.is_none() {
                    self.p.clear_labels();
                }
                PmAction::None
            }
            PmHit::EditEntry(id) => {
                if let Some(e) = store.entries.iter().find(|e| e.id == id) {
                    self.start_edit(e);
                }
                PmAction::ClearNotice
            }
            PmHit::DeleteEntry(id) => {
                if self.confirm_delete != Some(id) {
                    self.confirm_delete = Some(id);
                    PmAction::None
                } else {
                    self.confirm_delete = None;
                    if self.revealed_id == Some(id) {
                        self.revealed_id = None;
                        self.p.clear_labels();
                    }
                    PmAction::DeleteEntry(id)
                }
            }
            PmHit::EditGeneratePass => {
                if let Ok(pw) = crypto::generate_password(store.gen_opts) {
                    self.edit.password = pw;
                    self.edit.show_pass = true;
                }
                PmAction::None
            }
            PmHit::EditSave => self.submit_edit(lang),
            PmHit::GenCopy => PmAction::CopyGenerated,
            PmHit::GenRefresh => PmAction::Regenerate,
            PmHit::GenLenStep(d) => PmAction::ChangeGenLength(d),
            PmHit::GenToggleUpper => PmAction::ToggleGenOption(0),
            PmHit::GenToggleLower => PmAction::ToggleGenOption(1),
            PmHit::GenToggleDigits => PmAction::ToggleGenOption(2),
            PmHit::GenToggleSymbols => PmAction::ToggleGenOption(3),
            PmHit::ToggleChangeMaster => {
                self.changing_master = !self.changing_master;
                self.change_pass.clear();
                self.change_confirm.clear();
                self.change_show = false;
                self.focus = if self.changing_master { InputTarget::ChangePass } else { InputTarget::Search };
                PmAction::None
            }
            PmHit::CancelChangeMaster => {
                self.changing_master = false;
                self.change_pass.clear();
                self.change_confirm.clear();
                self.focus = InputTarget::Search;
                PmAction::None
            }
            PmHit::SubmitChangeMaster => self.submit_change_master(lang),
            PmHit::SwitchToWinHello => PmAction::SwitchToWinHello,
            PmHit::ExportEncrypted => self.submit_export(lang),
            PmHit::PickEncryptedImport => {
                self.pending_import_kind = Some(ImportPickKind::Encrypted);
                PmAction::PickImportFile
            }
            PmHit::SubmitEncryptedImport => self.submit_import_encrypted(lang),
            PmHit::ImportBrowserCsv => {
                self.pending_import_kind = Some(ImportPickKind::Csv);
                PmAction::StartImportBrowserCsv
            }
            _ => PmAction::None,
        }
    }

    fn submit_setup(&mut self, lang: Lang) -> PmAction {
        if self.setup_pass.as_str().chars().count() < 8 {
            return PmAction::SetError(
                lang.pick(
                    "Мастер-пароль должен содержать минимум 8 символов",
                    "Master password must be at least 8 characters",
                )
                .into(),
            );
        }
        if self.setup_pass != self.setup_confirm {
            return PmAction::SetError(
                lang.pick("Пароли не совпадают", "Passwords do not match").into(),
            );
        }
        let pw = self.setup_pass.clone();
        self.setup_pass.clear();
        self.setup_confirm.clear();
        self.p.clear_labels();
        PmAction::CreateVault(pw)
    }

    fn submit_recover_to_password(&mut self, lang: Lang) -> PmAction {
        if self.setup_pass.as_str().chars().count() < 8 {
            return PmAction::SetError(
                lang.pick(
                    "Мастер-пароль должен содержать минимум 8 символов",
                    "Master password must be at least 8 characters",
                )
                .into(),
            );
        }
        if self.setup_pass != self.setup_confirm {
            return PmAction::SetError(
                lang.pick("Пароли не совпадают", "Passwords do not match").into(),
            );
        }
        let pw = self.setup_pass.clone();
        self.setup_pass.clear();
        self.setup_confirm.clear();
        self.p.clear_labels();
        PmAction::RecoverToPassword(pw)
    }

    fn submit_unlock(&mut self, lang: Lang) -> PmAction {
        if self.unlock_pass.is_empty() {
            return PmAction::SetError(
                lang.pick("Введите мастер-пароль", "Enter your master password").into(),
            );
        }
        let pw = self.unlock_pass.clone();
        self.unlock_pass.clear();
        self.p.clear_labels();
        PmAction::UnlockVault(pw)
    }

    fn submit_edit(&mut self, lang: Lang) -> PmAction {
        if self.edit.url.trim().is_empty() && self.edit.title.trim().is_empty() {
            return PmAction::SetError(
                lang.pick("Укажите название или адрес сайта", "Enter a title or website URL").into(),
            );
        }
        if self.edit.password.is_empty() {
            return PmAction::SetError(lang.pick("Введите пароль", "Enter a password").into());
        }
        let action = PmAction::SaveEntry {
            edit_id: self.edit.edit_id,
            title: self.edit.title.clone(),
            url: self.edit.url.clone(),
            username: self.edit.username.clone(),
            password: self.edit.password.clone(),
            notes: self.edit.notes.clone(),
        };
        self.edit.clear();
        self.focus = InputTarget::Search;
        self.p.clear_labels();
        self.p.refade();
        action
    }

    fn submit_change_master(&mut self, lang: Lang) -> PmAction {
        if self.change_pass.as_str().chars().count() < 8 {
            return PmAction::SetError(
                lang.pick(
                    "Новый мастер-пароль должен быть не короче 8 символов",
                    "New master password must be at least 8 characters",
                )
                .into(),
            );
        }
        if self.change_pass != self.change_confirm {
            return PmAction::SetError(
                lang.pick("Пароли не совпадают", "Passwords do not match").into(),
            );
        }
        let pw = self.change_pass.clone();
        self.change_pass.clear();
        self.change_confirm.clear();
        self.changing_master = false;
        self.p.clear_labels();
        PmAction::ChangeMasterPassword(pw)
    }

    fn submit_export(&mut self, lang: Lang) -> PmAction {
        if self.export_pass.as_str().chars().count() < 8 {
            return PmAction::SetError(
                lang.pick(
                    "Задайте пароль файла экспорта (минимум 8 символов)",
                    "Set an export file password (at least 8 characters)",
                )
                .into(),
            );
        }
        if self.export_pass != self.export_confirm {
            return PmAction::SetError(
                lang.pick("Пароли файла экспорта не совпадают", "Export file passwords do not match").into(),
            );
        }
        let pw = self.export_pass.clone();
        PmAction::StartExportEncrypted(pw)
    }

    fn submit_import_encrypted(&mut self, lang: Lang) -> PmAction {
        let Some(path) = self.import_path.clone() else {
            return PmAction::SetError(
                lang.pick("Сначала выберите зашифрованный файл (.vpm)", "Choose an encrypted .vpm file first").into(),
            );
        };
        if self.import_pass.is_empty() {
            return PmAction::SetError(
                lang.pick("Введите пароль для расшифровки файла", "Enter the file password to decrypt").into(),
            );
        }
        let pw = self.import_pass.clone();
        self.import_pass.clear();
        self.p.clear_labels();
        PmAction::StartImportEncrypted { path, password: pw }
    }

    // ─────────── Отрисовка кадра ───────────

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        fs: &mut FontSystem,
        scale: f32,
        dt: f32,
        store: &PasswordStore,
        active_url: &str,
        lang: Lang,
        win: (f32, f32),
    ) -> bool {
        if !self.p.begin_frame(scale, dt, win) {
            return self.p.busy;
        }
        if let Some(cid) = self.confirm_delete
            && !store.entries.iter().any(|e| e.id == cid)
        {
            self.confirm_delete = None;
        }
        if let Some(rid) = self.revealed_id
            && !store.entries.iter().any(|e| e.id == rid)
        {
            self.revealed_id = None;
        }

        let mw = (win.0 - 48.0).clamp(320.0, 820.0);
        let mx = (win.0 - mw) * 0.5;
        let cw = mw - SIDE - 56.0;
        let right = mx + SIDE + 30.0 + cw;

        let site_matches = store.matching_for_url(active_url);
        let site_count = site_matches.len();

        let locked_sections = match store.status {
            VaultStatus::NotCreated => [lang.pick("Создание", "Setup")],
            VaultStatus::Locked => [lang.pick("Вход", "Unlock")],
            VaultStatus::Unlocked => [""],
        };
        let unlocked_sections = section_titles(lang);
        let badges = [store.entries.len(), site_count, 0, store.audit.total_issues(), 0];

        // Заранее считаем ширину кнопок в шапке для обрезки заголовка
        let mut head_right_limit: Option<f32> = None;
        let add_text = if cw >= 380.0 {
            lang.pick("Добавить", "Add")
        } else {
            "+"
        };
        let add_lab = self.p.label(fs, add_text, 12.5, false);
        let add_w = (self.p.text_w(add_lab) + 34.0).min(cw * 0.34);
        let lock_w = 32.0;
        let back_lab = self.p.label(fs, lang.pick("Назад", "Back"), 12.5, false);
        let back_w = self.p.text_w(back_lab) + 24.0;

        if store.status == VaultStatus::Unlocked {
            if self.edit.active {
                head_right_limit = Some(right - back_w - 12.0);
            } else {
                head_right_limit = Some(right - add_w - lock_w - 20.0);
            }
        }

        let sections_slice: &[&str] = match store.status {
            VaultStatus::Unlocked => &unlocked_sections,
            _ => &locked_sections,
        };
        if store.status != VaultStatus::Unlocked {
            self.p.section = 0;
        }

        let hint = MenuKind::Passwords.close_hint(lang);
        let cfg = ChromeCfg {
            current: MenuKind::Passwords,
            lang,
            title: lang.pick("Пароли", "Passwords"),
            search_placeholder: lang.pick("Поиск паролей", "Search passwords"),
            search_results_title: i18n::search_results_title(lang),
            sections: sections_slice,
            badges: if store.status == VaultStatus::Unlocked { Some(&badges) } else { None },
            hint: &hint,
            outside: PmHit::Outside,
            panel: PmHit::Panel,
            search_box: PmHit::SearchBox,
            clear_search: PmHit::ClearSearch,
            section_hit: PmHit::Section,
            switch_hit: PmHit::SwitchMenu,
        };
        let (mut l, g) = self.p.draw_chrome(fs, dt, &cfg, head_right_limit);
        let fa = |c: Rgba| with_alpha(c, g.fade);

        // ── Кнопки в шапке (только когда хранилище разблокировано) ──
        if store.status == VaultStatus::Unlocked {
            let bh = 30.0;
            let by = g.my + 34.0 - bh * 0.5 + g.dy;
            let mid = by + bh * 0.5;
            if self.edit.active {
                let bx = g.right - back_w;
                let br: R = [bx, by, back_w, bh];
                let ba = l.pin(g.rg, TL, br[0], br[1]);
                let b_br = l.pin(g.rg, ba, g.right, br[1] + bh);
                let bplace = Place::new(br, ba).far(b_br, b_br);
                let hv = self.p.hover_anim(anim_id(20, 0, 0), PmHit::EditCancel, dt);
                let bg = mix(theme::FIELD_BG, theme::TAB_HOVER, hv);
                l.quad(Q::new(bplace, fa(bg), 8.0).border(1.0, fa(CARD_BORDER)));
                l.text(back_lab, ba, (bx + back_w * 0.5, mid), 0.5, bplace, fa(theme::TEXT));
                l.hit(br, PmHit::EditCancel);
            } else {
                // Кнопка блокировки (справа)
                let lx = g.right - lock_w;
                let lr: R = [lx, by, lock_w, bh];
                let la = l.pin(g.rg, TL, lr[0], lr[1]);
                let l_br = l.pin(g.rg, la, g.right, lr[1] + bh);
                let lplace = Place::new(lr, la).far(l_br, l_br);
                let lhv = self.p.hover_anim(anim_id(20, 1, 0), PmHit::LockNow, dt);
                let lbg = mix(theme::FIELD_BG, with_alpha(theme::ACCENT_DIM, 0.55), lhv);
                l.quad(Q::new(lplace, fa(lbg), 8.0).border(1.0, fa(mix(CARD_BORDER, theme::ACCENT, lhv * 0.5))));
                let lic = self.p.label_of(fs, ICON_LOCK, 12.0, Font::Icon);
                l.text(lic, la, (lx + lock_w * 0.5, mid), 0.5, lplace, fa(mix(theme::TEXT_DIM, theme::TEXT, lhv)));
                l.hit(lr, PmHit::LockNow);

                // Кнопка «+ Добавить»
                let ax = lx - 8.0 - add_w;
                let ar: R = [ax, by, add_w, bh];
                let aa = l.pin(g.rg, TL, ar[0], ar[1]);
                let a_br = l.pin(g.rg, aa, ax + add_w, ar[1] + bh);
                let aplace = Place::new(ar, aa).far(a_br, a_br);
                let ahv = self.p.hover_anim(anim_id(20, 2, 0), PmHit::AddNew, dt);
                let abg = mix(with_alpha(theme::ACCENT_DIM, 0.55), with_alpha(theme::ACCENT_DIM, 0.90), ahv);
                let abrd = mix(with_alpha(theme::ACCENT, 0.35), with_alpha(theme::ACCENT, 0.72), ahv);
                l.quad(Q::new(aplace, fa(abg), 8.0).border(1.0, fa(abrd)));
                let aic = self.p.label_of(fs, ICON_ADD, 11.0, Font::Icon);
                l.text(aic, aa, (ax + 11.0, mid), 0.0, aplace, fa(mix(theme::ACCENT, [1.0; 4], ahv * 0.35)));
                l.text(add_lab, aa, (ax + 27.0, mid), 0.0, aplace, fa(mix(theme::TEXT, [1.0; 4], ahv * 0.35)));
                l.hit(ar, PmHit::AddNew);
            }
        }

        // ── Плашка уведомления / ошибки или фонового статуса ──
        let mut list_top = g.my + 58.0;
        let active_notice: Option<(String, bool, bool)> = if store.busy {
            Some((
                store
                    .busy_label
                    .clone()
                    .unwrap_or_else(|| lang.pick("Выполняется шифрование…", "Encrypting…").into()),
                false,
                false,
            ))
        } else {
            store.notice.as_ref().map(|(m, e)| (m.clone(), *e, true))
        };
        if let Some((msg, is_err, dismissible)) = active_notice {
            let nh = 34.0;
            let ny = g.my + 58.0 + g.dy;
            let nr: R = [g.cx, ny, g.cw, nh];
            let na = l.pin(g.ca, TL, nr[0], nr[1]);
            let n_br = l.pin(g.rg, na, g.right, nr[1] + nh);
            let nplace = Place::new(nr, na).far(n_br, n_br);
            let (bg, border, tc) = if is_err {
                (with_alpha(theme::CLOSE_RED, 0.16), with_alpha(theme::CLOSE_RED, 0.48), [1.0, 0.78, 0.80, 1.0])
            } else {
                (with_alpha(theme::ACCENT_DIM, 0.34), with_alpha(theme::ACCENT, 0.42), theme::TEXT)
            };
            l.quad(Q::new(nplace, fa(bg), 8.0).border(1.0, fa(border)));
            let text_clip = Place::new([g.cx + 12.0, ny, (g.cw - 44.0).max(40.0), nh], na).far(n_br, n_br);
            let ml = self.p.label(fs, &msg, 12.0, false);
            l.text(ml, na, (g.cx + 12.0, ny + nh * 0.5), 0.0, text_clip, fa(tc));
            if dismissible {
                let cr: R = [g.right - 28.0, ny + 5.0, 24.0, 24.0];
                let ca = l.pin(g.rg, na, cr[0], cr[1]);
                let hv = self.p.hover_anim(anim_id(21, 0, 0), PmHit::CloseNotice, dt);
                if hv > 0.001 {
                    l.quad(Q::new(Place::new(cr, ca), fa(with_alpha(theme::HOVER, hv * 1.5)), 6.0));
                }
                let x = self.p.label_of(fs, ICON_CLEAR, 9.0, Font::Icon);
                l.text(x, ca, (cr[0] + 12.0, cr[1] + 12.0), 0.5, Place::new(cr, ca), fa(mix(theme::TEXT_DIM, theme::TEXT, hv)));
                l.hit(cr, PmHit::CloseNotice);
            }
            list_top = g.my + 100.0;
        }

        // ── Основное содержимое правой колонки ──
        match store.status {
            VaultStatus::NotCreated => self.draw_setup(fs, &mut l, &g, list_top, store, lang, dt),
            VaultStatus::Locked => self.draw_unlock(fs, &mut l, &g, list_top, store, lang, dt),
            VaultStatus::Unlocked if self.edit.active => {
                self.draw_edit_form(fs, &mut l, &g, list_top, lang, dt);
            }
            VaultStatus::Unlocked if self.p.searching() => {
                self.draw_entries_list(fs, &mut l, &g, list_top, store, active_url, true, false, lang, dt);
            }
            VaultStatus::Unlocked => match self.p.section {
                0 => self.draw_entries_list(fs, &mut l, &g, list_top, store, active_url, false, false, lang, dt),
                1 => self.draw_entries_list(fs, &mut l, &g, list_top, store, active_url, false, true, lang, dt),
                2 => self.draw_generator(fs, &mut l, &g, list_top, store, lang, dt),
                3 => self.draw_security(fs, &mut l, &g, list_top, store, lang, dt),
                4 => self.draw_import_export(fs, &mut l, &g, list_top, store, lang, dt),
                _ => {}
            },
        }

        self.p.finish_frame(l)
    }

    // ─────────── Экран 1: Первичное создание хранилища ───────────

    fn draw_setup(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PmHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &PasswordStore,
        lang: Lang,
        dt: f32,
    ) {
        let ix = g.cx + 18.0;
        let iw = g.cw - 36.0;

        // ── Вариант А: ПИН-код Windows настроен → мастер-пароль создавать не нужно ──
        if !self.setup_use_password && store.win_hello.is_available() {
            let btn1_txt = if store.busy {
                #[cfg(target_os = "macos")]
                {
                    lang.pick("Подтверждение Touch ID…", "Verifying Touch ID…")
                }
                #[cfg(not(target_os = "macos"))]
                {
                    lang.pick("Подтверждение Windows Hello…", "Verifying Windows Hello…")
                }
            } else {
                #[cfg(target_os = "macos")]
                {
                    lang.pick("Открыть с Touch ID / macOS", "Continue with Touch ID")
                }
                #[cfg(not(target_os = "macos"))]
                {
                    lang.pick("Открыть с ПИН-кодом Windows", "Continue with Windows PIN")
                }
            };
            let btn2_txt = lang.pick("Задать мастер-пароль", "Use master password");
            let l1 = self.p.label(fs, btn1_txt, 12.5, true);
            let l2 = self.p.label(fs, btn2_txt, 12.5, false);
            let w1 = (self.p.text_w(l1) + 32.0).clamp(200.0, iw);
            let w2 = (self.p.text_w(l2) + 26.0).clamp(140.0, iw);
            let two_rows = w1 + 12.0 + w2 > iw;

            let card_h = if two_rows { 268.0 } else { 228.0 };
            let total = card_h + 44.0;
            let lg = self.p.setup_list(l, g, list_top, total, dt);
            let fa = |c: Rgba| with_alpha(c, g.fade);
            let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);

            let y0 = lg.first_y + g.dy - self.p.scroll.value;
            let ca = l.pin(g.ca, lg.l_top, g.cx, y0);
            let cbr = l.pin(g.rg, ca, g.right, y0 + card_h);
            let card = Place::new([g.cx, y0, g.cw, card_h], ca).far(cbr, cbr);
            l.quad(fill(card, fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

            let kic = self.p.label_of(fs, ICON_KEY, 16.0, Font::Icon);
            l.text(kic, ca, (ix, y0 + 26.0), 0.0, lg.clip, fa(theme::ACCENT));
            let h1 = self.p.label(
                fs,
                #[cfg(target_os = "macos")]
                lang.pick("Вход через Touch ID / macOS", "Sign in with Touch ID"),
                #[cfg(not(target_os = "macos"))]
                lang.pick("Вход по ПИН-коду Windows", "Sign in with Windows PIN"),
                15.0,
                true,
            );
            l.text(h1, ca, (ix + 24.0, y0 + 26.0), 0.0, lg.clip, fa(theme::TEXT));
            let sub = self.p.label(
                fs,
                #[cfg(target_os = "macos")]
                lang.pick(
                    "На Mac доступна системная проверка — отдельный пароль не нужен",
                    "Touch ID / macOS login is available — no separate master password needed",
                ),
                #[cfg(not(target_os = "macos"))]
                lang.pick(
                    "На ПК настроен ПИН-код Windows — создавать отдельный пароль не нужно",
                    "Windows PIN is configured — no separate master password needed",
                ),
                12.0,
                false,
            );
            l.text(sub, ca, (ix, y0 + 50.0), 0.0, lg.clip, fa(theme::TEXT_DIM));

            self.draw_primary_button(
                fs,
                l,
                &lg,
                ca,
                [ix, y0 + 84.0, w1, 36.0],
                btn1_txt,
                PmHit::SubmitSetupWinHello,
                !store.busy,
                anim_id(30, 10, 0),
                g.fade,
                dt,
            );
            let btn2_rect = if two_rows {
                [ix, y0 + 128.0, w2, 34.0]
            } else {
                [ix + w1 + 12.0, y0 + 84.0, w2, 36.0]
            };
            self.draw_secondary_button(
                fs,
                l,
                &lg,
                ca,
                btn2_rect,
                btn2_txt,
                PmHit::ToggleSetupPasswordMode,
                anim_id(30, 11, 0),
                g.fade,
                dt,
            );

            let tip_y = if two_rows { y0 + 186.0 } else { y0 + 146.0 };
            let tip1 = self.p.label(
                fs,
                #[cfg(target_os = "macos")]
                lang.pick(
                    "Ключ хранилища (AES-256-GCM) защищён через Связку ключей macOS и Touch ID.",
                    "Vault key (AES-256-GCM) is protected via macOS Keychain and Touch ID.",
                ),
                #[cfg(not(target_os = "macos"))]
                lang.pick(
                    "Ключ хранилища (AES-256-GCM) защищён через Windows DPAPI и ПИН-код Windows Hello.",
                    "Vault key (AES-256-GCM) is protected via Windows DPAPI and your Windows Hello PIN.",
                ),
                11.5,
                false,
            );
            l.text(tip1, ca, (ix, tip_y), 0.0, lg.clip, fa(theme::TEXT_FAINT));
            let tip2 = self.p.label(
                fs,
                lang.pick(
                    "После входа доступен импорт .vpm с паролем и .csv из других браузеров.",
                    "After sign-in you can import encrypted .vpm backups or .csv files from other browsers.",
                ),
                11.5,
                false,
            );
            l.text(tip2, ca, (ix, tip_y + 20.0), 0.0, lg.clip, fa(theme::TEXT_FAINT));
            let tip3 = self.p.label(
                fs,
                lang.pick(
                    "Переключиться на мастер-пароль можно в любой момент в разделе «Безопасность».",
                    "You can switch to a master password anytime in the \"Security\" section.",
                ),
                11.5,
                false,
            );
            l.text(tip3, ca, (ix, tip_y + 40.0), 0.0, lg.clip, fa(theme::TEXT_FAINT));

            self.p.draw_scrollbar(l, g, &lg);
            return;
        }

        // ── Вариант Б: Проверка Windows Hello ещё завершается (обычно < 5 мс) ──
        if !self.setup_use_password && store.win_hello == HelloAvailability::Unknown {
            let card_h = 152.0;
            let lg = self.p.setup_list(l, g, list_top, card_h + 40.0, dt);
            let fa = |c: Rgba| with_alpha(c, g.fade);
            let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);

            let y0 = lg.first_y + g.dy - self.p.scroll.value;
            let ca = l.pin(g.ca, lg.l_top, g.cx, y0);
            let cbr = l.pin(g.rg, ca, g.right, y0 + card_h);
            l.quad(fill(Place::new([g.cx, y0, g.cw, card_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

            let h1 = self.p.label(
                fs,
                lang.pick("Защищённое хранилище паролей", "Encrypted password vault"),
                15.0,
                true,
            );
            l.text(h1, ca, (ix, y0 + 26.0), 0.0, lg.clip, fa(theme::TEXT));
            let sub = self.p.label(
                fs,
                lang.pick("Проверка доступности ПИН-кода Windows…", "Checking Windows PIN availability…"),
                12.0,
                false,
            );
            l.text(sub, ca, (ix, y0 + 50.0), 0.0, lg.clip, fa(theme::TEXT_DIM));

            let btn_txt = lang.pick("Задать мастер-пароль", "Set master password");
            let bl = self.p.label(fs, btn_txt, 12.5, false);
            let bw = (self.p.text_w(bl) + 28.0).clamp(160.0, iw);
            self.draw_secondary_button(
                fs,
                l,
                &lg,
                ca,
                [ix, y0 + 88.0, bw, 34.0],
                btn_txt,
                PmHit::ToggleSetupPasswordMode,
                anim_id(30, 12, 0),
                g.fade,
                dt,
            );
            self.p.draw_scrollbar(l, g, &lg);
            return;
        }

        // ── Вариант В: Создание хранилища с мастер-паролем (ПИН-кода нет или выбран вручную) ──
        let has_hello = store.win_hello.is_available();
        let card_h = if has_hello { 310.0 } else { 330.0 };
        let total = card_h + 50.0;
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);

        let y0 = lg.first_y + g.dy - self.p.scroll.value;
        let ca = l.pin(g.ca, lg.l_top, g.cx, y0);
        let cbr = l.pin(g.rg, ca, g.right, y0 + card_h);
        let card = Place::new([g.cx, y0, g.cw, card_h], ca).far(cbr, cbr);
        l.quad(fill(card, fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

        let h1 = self.p.label(
            fs,
            lang.pick("Защищённое хранилище паролей", "Encrypted password vault"),
            15.0,
            true,
        );
        l.text(h1, ca, (ix, y0 + 26.0), 0.0, lg.clip, fa(theme::TEXT));
        let sub = self.p.label(
            fs,
            lang.pick(
                "Шифрование Argon2id (64 МБ) + AES-256-GCM · ключ не хранится на диске",
                "Argon2id (64 MiB) + AES-256-GCM · master key is never stored on disk",
            ),
            12.0,
            false,
        );
        l.text(sub, ca, (ix, y0 + 48.0), 0.0, lg.clip, fa(theme::TEXT_DIM));

        let pass_disp = masked_or_plain(self.setup_pass.as_str(), self.setup_show);
        self.draw_input(
            fs,
            l,
            g,
            &lg,
            ca,
            [ix, y0 + 74.0, iw, 34.0],
            InputTarget::SetupPass,
            lang.pick("Мастер-пароль (минимум 8 символов)", "Master password (at least 8 characters)"),
            &pass_disp,
            Some(self.setup_show),
            dt,
        );
        let setup_score = assess_password(self.setup_pass.as_str());
        self.draw_strength_bar(fs, l, g, &lg, ca, ix, y0 + 116.0, iw, setup_score, lang);

        let conf_disp = masked_or_plain(self.setup_confirm.as_str(), self.setup_show);
        self.draw_input(
            fs,
            l,
            g,
            &lg,
            ca,
            [ix, y0 + 146.0, iw, 34.0],
            InputTarget::SetupConfirm,
            lang.pick("Повторите мастер-пароль", "Confirm master password"),
            &conf_disp,
            None,
            dt,
        );

        let btn_txt = if store.busy {
            lang.pick("Создание хранилища…", "Creating vault…")
        } else {
            lang.pick("Создать хранилище", "Create vault")
        };
        let b1_w = if has_hello { 200.0 } else { 220.0 };
        self.draw_primary_button(
            fs,
            l,
            &lg,
            ca,
            [ix, y0 + 198.0, b1_w, 36.0],
            btn_txt,
            PmHit::SubmitSetup,
            !store.busy,
            anim_id(30, 0, 0),
            g.fade,
            dt,
        );
        if has_hello {
            let back_txt = lang.pick("ПИН-код Windows", "Use Windows PIN");
            let bl = self.p.label(fs, back_txt, 12.5, false);
            let bw = (self.p.text_w(bl) + 28.0).clamp(140.0, (iw - b1_w - 12.0).max(120.0));
            self.draw_secondary_button(
                fs,
                l,
                &lg,
                ca,
                [ix + b1_w + 12.0, y0 + 198.0, bw, 36.0],
                back_txt,
                PmHit::ToggleSetupPasswordMode,
                anim_id(30, 1, 0),
                g.fade,
                dt,
            );
        }

        let tip1 = self.p.label(
            fs,
            lang.pick(
                "Запомните мастер-пароль: при его потере расшифровать хранилище невозможно.",
                "Remember your master password: if lost, the vault cannot be recovered.",
            ),
            11.5,
            false,
        );
        l.text(tip1, ca, (ix, y0 + 258.0), 0.0, lg.clip, fa(theme::TEXT_FAINT));
        let tip2 = self.p.label(
            fs,
            lang.pick(
                "После создания доступен импорт .vpm с паролем и .csv из других браузеров.",
                "After setup you can import encrypted .vpm backups or .csv files from other browsers.",
            ),
            11.5,
            false,
        );
        l.text(tip2, ca, (ix, y0 + 278.0), 0.0, lg.clip, fa(theme::TEXT_FAINT));
        if !has_hello {
            let tip3 = self.p.label(
                fs,
                lang.pick(
                    "Если настроить ПИН-код в Windows Hello, отдельный мастер-пароль не понадобится.",
                    "If you set up a Windows Hello PIN, no separate master password is needed.",
                ),
                11.5,
                false,
            );
            l.text(tip3, ca, (ix, y0 + 298.0), 0.0, lg.clip, fa(theme::TEXT_FAINT));
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Экран 2: Разблокировка хранилища ───────────

    fn draw_unlock(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PmHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &PasswordStore,
        lang: Lang,
        dt: f32,
    ) {
        let ix = g.cx + 18.0;
        let iw = g.cw - 36.0;

        // ── Вариант А: Хранилище защищено ПИН-кодом Windows (Windows Hello) ──
        if store.vault_auth == VaultAuth::WindowsHello {
            if store.win_hello == HelloAvailability::Unavailable {
                // Пользователь отключил ПИН-код Windows после создания хранилища — предлагаем
                // перепроверить ПИН-код или задать мастер-пароль без потери данных.
                let card_h = 314.0;
                let lg = self.p.setup_list(l, g, list_top, card_h + 44.0, dt);
                let fa = |c: Rgba| with_alpha(c, g.fade);
                let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);

                let y0 = lg.first_y + g.dy - self.p.scroll.value;
                let ca = l.pin(g.ca, lg.l_top, g.cx, y0);
                let cbr = l.pin(g.rg, ca, g.right, y0 + card_h);
                l.quad(fill(Place::new([g.cx, y0, g.cw, card_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

                let wic = self.p.label_of(fs, ICON_WARN, 16.0, Font::Icon);
                l.text(wic, ca, (ix, y0 + 26.0), 0.0, lg.clip, fa(WARN_AMBER));
                let h1 = self.p.label(
                    fs,
                    lang.pick("ПИН-код Windows отключён", "Windows PIN is disabled"),
                    15.0,
                    true,
                );
                l.text(h1, ca, (ix + 24.0, y0 + 26.0), 0.0, lg.clip, fa(theme::TEXT));
                let sub = self.p.label(
                    fs,
                    lang.pick(
                        "Включите ПИН-код в Windows или задайте мастер-пароль для открытия хранилища",
                        "Re-enable Windows PIN in Windows Settings, or set a master password to unlock",
                    ),
                    12.0,
                    false,
                );
                l.text(sub, ca, (ix, y0 + 50.0), 0.0, lg.clip, fa(theme::TEXT_DIM));

                let pass_disp = masked_or_plain(self.setup_pass.as_str(), self.setup_show);
                self.draw_input(
                    fs,
                    l,
                    g,
                    &lg,
                    ca,
                    [ix, y0 + 76.0, iw, 34.0],
                    InputTarget::SetupPass,
                    lang.pick("Новый мастер-пароль (минимум 8 символов)", "New master password (at least 8 characters)"),
                    &pass_disp,
                    Some(self.setup_show),
                    dt,
                );
                let rec_score = assess_password(self.setup_pass.as_str());
                self.draw_strength_bar(fs, l, g, &lg, ca, ix, y0 + 118.0, iw, rec_score, lang);

                let conf_disp = masked_or_plain(self.setup_confirm.as_str(), self.setup_show);
                self.draw_input(
                    fs,
                    l,
                    g,
                    &lg,
                    ca,
                    [ix, y0 + 148.0, iw, 34.0],
                    InputTarget::SetupConfirm,
                    lang.pick("Повторите мастер-пароль", "Confirm master password"),
                    &conf_disp,
                    None,
                    dt,
                );

                let b1_txt = if store.busy {
                    lang.pick("Перешифровка…", "Re-encrypting…")
                } else {
                    lang.pick("Задать пароль и открыть", "Set password & unlock")
                };
                let b2_txt = lang.pick("Проверить ПИН-код", "Check PIN again");
                let l1 = self.p.label(fs, b1_txt, 12.5, true);
                let l2 = self.p.label(fs, b2_txt, 12.5, false);
                let w1 = (self.p.text_w(l1) + 28.0).clamp(180.0, iw);
                let w2 = (self.p.text_w(l2) + 24.0).clamp(130.0, (iw - w1 - 12.0).max(120.0));
                self.draw_primary_button(
                    fs,
                    l,
                    &lg,
                    ca,
                    [ix, y0 + 200.0, w1, 36.0],
                    b1_txt,
                    PmHit::SubmitRecoverToPassword,
                    !store.busy,
                    anim_id(31, 10, 0),
                    g.fade,
                    dt,
                );
                if w1 + 12.0 + w2 <= iw {
                    self.draw_secondary_button(
                        fs,
                        l,
                        &lg,
                        ca,
                        [ix + w1 + 12.0, y0 + 200.0, w2, 36.0],
                        b2_txt,
                        PmHit::RecheckWinHello,
                        anim_id(31, 11, 0),
                        g.fade,
                        dt,
                    );
                }

                let tip = self.p.label(
                    fs,
                    lang.pick(
                        "Ваши пароли сохранены: после задания мастер-пароля хранилище перешифруется.",
                        "Your passwords are safe: setting a master password re-encrypts the vault.",
                    ),
                    11.5,
                    false,
                );
                l.text(tip, ca, (ix, y0 + 260.0), 0.0, lg.clip, fa(theme::TEXT_FAINT));

                self.p.draw_scrollbar(l, g, &lg);
                return;
            }

            let card_h = 192.0;
            let lg = self.p.setup_list(l, g, list_top, card_h + 44.0, dt);
            let fa = |c: Rgba| with_alpha(c, g.fade);
            let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);

            let y0 = lg.first_y + g.dy - self.p.scroll.value;
            let ca = l.pin(g.ca, lg.l_top, g.cx, y0);
            let cbr = l.pin(g.rg, ca, g.right, y0 + card_h);
            l.quad(fill(Place::new([g.cx, y0, g.cw, card_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

            let lock_ic = self.p.label_of(fs, ICON_LOCK, 16.0, Font::Icon);
            l.text(lock_ic, ca, (ix, y0 + 28.0), 0.0, lg.clip, fa(theme::ACCENT));
            let h1 = self.p.label(
                fs,
                lang.pick("Хранилище заблокировано", "Vault is locked"),
                15.0,
                true,
            );
            l.text(h1, ca, (ix + 24.0, y0 + 28.0), 0.0, lg.clip, fa(theme::TEXT));
            let sub = self.p.label(
                fs,
                #[cfg(target_os = "macos")]
                lang.pick(
                    "Подтвердите вход через Touch ID или пароль macOS",
                    "Verify with Touch ID or your macOS password",
                ),
                #[cfg(not(target_os = "macos"))]
                lang.pick(
                    "Подтвердите вход ПИН-кодом или биометрией Windows Hello",
                    "Verify with your Windows PIN or Windows Hello biometrics",
                ),
                12.0,
                false,
            );
            l.text(sub, ca, (ix, y0 + 52.0), 0.0, lg.clip, fa(theme::TEXT_DIM));

            let btn_txt = if store.busy {
                #[cfg(target_os = "macos")]
                {
                    lang.pick("Подтверждение Touch ID…", "Verifying Touch ID…")
                }
                #[cfg(not(target_os = "macos"))]
                {
                    lang.pick("Подтверждение Windows Hello…", "Verifying Windows Hello…")
                }
            } else if store.win_hello == HelloAvailability::Unknown {
                #[cfg(target_os = "macos")]
                {
                    lang.pick("Проверка Touch ID…", "Checking Touch ID…")
                }
                #[cfg(not(target_os = "macos"))]
                {
                    lang.pick("Проверка Windows Hello…", "Checking Windows Hello…")
                }
            } else {
                #[cfg(target_os = "macos")]
                {
                    lang.pick("Войти через Touch ID", "Unlock with Touch ID")
                }
                #[cfg(not(target_os = "macos"))]
                {
                    lang.pick("Войти по ПИН-коду Windows", "Unlock with Windows PIN")
                }
            };
            let bl = self.p.label(fs, btn_txt, 12.5, true);
            let bw = (self.p.text_w(bl) + 36.0).clamp(210.0, iw);
            self.draw_primary_button(
                fs,
                l,
                &lg,
                ca,
                [ix, y0 + 88.0, bw, 36.0],
                btn_txt,
                PmHit::SubmitUnlockWinHello,
                !store.busy && store.win_hello.is_available(),
                anim_id(31, 20, 0),
                g.fade,
                dt,
            );

            let tip = self.p.label(
                fs,
                lang.pick(
                    "При блокировке и закрытии браузера ключ и пароли затираются из памяти.",
                    "Keys and passwords are zeroized from memory on lock or browser exit.",
                ),
                11.5,
                false,
            );
            l.text(tip, ca, (ix, y0 + 150.0), 0.0, lg.clip, fa(theme::TEXT_FAINT));

            self.p.draw_scrollbar(l, g, &lg);
            return;
        }

        // ── Вариант Б: Разблокировка мастер-паролем ──
        let total = 260.0;
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);

        let y0 = lg.first_y + g.dy - self.p.scroll.value;
        let card_h = 224.0;
        let ca = l.pin(g.ca, lg.l_top, g.cx, y0);
        let cbr = l.pin(g.rg, ca, g.right, y0 + card_h);
        l.quad(fill(Place::new([g.cx, y0, g.cw, card_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

        let lock_ic = self.p.label_of(fs, ICON_LOCK, 16.0, Font::Icon);
        l.text(lock_ic, ca, (ix, y0 + 28.0), 0.0, lg.clip, fa(theme::ACCENT));
        let h1 = self.p.label(
            fs,
            lang.pick("Хранилище заблокировано", "Vault is locked"),
            15.0,
            true,
        );
        l.text(h1, ca, (ix + 24.0, y0 + 28.0), 0.0, lg.clip, fa(theme::TEXT));
        let sub = self.p.label(
            fs,
            lang.pick(
                "Введите мастер-пароль для расшифровки базы в оперативной памяти",
                "Enter your master password to decrypt the vault in memory",
            ),
            12.0,
            false,
        );
        l.text(sub, ca, (ix, y0 + 52.0), 0.0, lg.clip, fa(theme::TEXT_DIM));

        let disp = masked_or_plain(self.unlock_pass.as_str(), self.unlock_show);
        self.draw_input(
            fs,
            l,
            g,
            &lg,
            ca,
            [ix, y0 + 82.0, iw, 36.0],
            InputTarget::UnlockPass,
            lang.pick("Мастер-пароль", "Master password"),
            &disp,
            Some(self.unlock_show),
            dt,
        );

        let rem = store.blocked_remaining_secs();
        let enabled = !store.busy && rem == 0;
        let btn_txt: String = if store.busy {
            lang.pick("Расшифровка…", "Decrypting…").into()
        } else if rem > 0 {
            match lang {
                Lang::Ru => format!("Подождите {rem} с"),
                Lang::En => format!("Wait {rem}s"),
            }
        } else {
            lang.pick("Разблокировать", "Unlock").into()
        };
        self.draw_primary_button(
            fs,
            l,
            &lg,
            ca,
            [ix, y0 + 136.0, 200.0, 36.0],
            &btn_txt,
            PmHit::SubmitUnlock,
            enabled,
            anim_id(31, 0, 0),
            g.fade,
            dt,
        );

        let tip = self.p.label(
            fs,
            lang.pick(
                "При блокировке и закрытии браузера ключ и пароли затираются из памяти.",
                "Keys and passwords are zeroized from memory on lock or browser exit.",
            ),
            11.5,
            false,
        );
        l.text(tip, ca, (ix, y0 + 194.0), 0.0, lg.clip, fa(theme::TEXT_FAINT));

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Экран 3: Список записей («Все пароли» / «Этот сайт» / поиск) ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_entries_list(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PmHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &PasswordStore,
        active_url: &str,
        searching: bool,
        only_this_site: bool,
        lang: Lang,
        dt: f32,
    ) {
        let words: Vec<String> = if searching {
            norm(self.p.query()).split_whitespace().map(String::from).collect()
        } else {
            Vec::new()
        };
        let ids: Vec<u64> = store
            .entries
            .iter()
            .filter(|e| {
                if searching {
                    let hay = norm(&format!("{} {} {} {}", e.title, e.url, e.username, e.notes));
                    words.iter().all(|w| hay.contains(w.as_str()))
                } else if only_this_site {
                    match_entry_to_page(&e.url, active_url) != MatchKind::None
                } else {
                    true
                }
            })
            .map(|e| e.id)
            .collect();

        let n = ids.len();
        let total = n as f32 * ROW_H + 12.0;
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);

        if n == 0 {
            let (head, sub): (String, String) = if searching {
                (i18n::no_results(lang, self.p.query().trim()), String::new())
            } else if only_this_site {
                (
                    lang.pick("Для этого сайта нет сохранённых паролей", "No saved passwords for this site").into(),
                    lang.pick(
                        "Нажмите «+ Добавить», чтобы сохранить вход для открытой страницы",
                        "Click \"+ Add\" to save credentials for the current page",
                    )
                    .into(),
                )
            } else {
                (
                    lang.pick("Паролей пока нет", "No passwords yet").into(),
                    lang.pick(
                        "Нажмите «+ Добавить» или импортируйте пароли в разделе «Импорт и экспорт»",
                        "Click \"+ Add\" or import passwords in \"Import & export\"",
                    )
                    .into(),
                )
            };
            let hl = self.p.label(fs, &head, 13.5, false);
            l.text(hl, lg.l_origin, (g.cx, lg.first_y + 22.0 + g.dy), 0.0, lg.clip, fa(theme::TEXT_DIM));
            if !sub.is_empty() {
                let sl = self.p.label(fs, &sub, 12.0, false);
                l.text(sl, lg.l_origin, (g.cx, lg.first_y + 44.0 + g.dy), 0.0, lg.clip, fa(theme::TEXT_FAINT));
            }
            self.p.draw_scrollbar(l, g, &lg);
            return;
        }

        let mut y = lg.first_y + g.dy - self.p.scroll.value;
        let mut prev: Option<usize> = None;
        for (ri, id) in ids.into_iter().enumerate() {
            if y >= lg.bottom {
                break;
            }
            if y + ROW_H <= lg.top {
                y += ROW_H;
                continue;
            }
            let Some(item) = store.entries.iter().find(|e| e.id == id) else { continue };
            let key = item.id & 0xFF_FFFF;
            let mid = y + ROW_H * 0.5;
            let ra = l.pin(g.ca, prev.unwrap_or(lg.l_top), g.cx, y);
            let rr = l.pin(g.rg, ra, g.right, y);
            prev = Some(ra);

            if ri + 1 < n {
                l.quad(fill(Place::new([g.cx, y + ROW_H - 0.5, g.cw, 1.0], ra).far_x(rr), fa(DIVIDER), 0.0));
            }

            // ── Кнопки действий справа налево: Удалить, Изменить, Показать, Копировать, Вставить ──
            let confirming = self.confirm_delete == Some(id);
            let rm_hit = PmHit::DeleteEntry(id);
            let rm_hv = self.p.hover_anim(anim_id(40, key, confirming as u64), rm_hit, dt);
            let mut cursor_x = if confirming {
                let cl = self.p.label(fs, lang.pick("Удалить?", "Delete?"), 12.0, false);
                let rw = self.p.text_w(cl) + 18.0;
                let rh = 28.0;
                let rx = g.right - rw;
                let ry = mid - rh * 0.5;
                let r_a = l.pin(rr, ra, rx, ry);
                let r_br = l.pin(rr, r_a, g.right, ry + rh);
                let bg = mix(with_alpha(theme::CLOSE_RED, 0.78), theme::CLOSE_RED, rm_hv);
                l.quad(fill(Place::new([rx, ry, rw, rh], r_a).far(r_br, r_br), fa(bg), 7.0));
                l.text(cl, r_a, (rx + rw * 0.5, mid), 0.5, lg.clip, fa([1.0; 4]));
                l.hit(cut([rx, ry, rw, rh]), rm_hit);
                rx - 4.0
            } else {
                let b = 30.0;
                let rx = g.right - b;
                let ry = mid - b * 0.5;
                let r_a = l.pin(rr, ra, rx, ry);
                if rm_hv > 0.001 {
                    l.quad(fill(Place::new([rx, ry, b, b], r_a), fa(with_alpha(theme::CLOSE_RED, 0.22 * rm_hv)), 8.0));
                }
                let tr = self.p.label_of(fs, ICON_TRASH, 13.0, Font::Icon);
                l.text(tr, r_a, (rx + b * 0.5, mid), 0.5, lg.clip, fa(mix(theme::TEXT_DIM, ERR_RED, rm_hv)));
                l.hit(cut([rx, ry, b, b]), rm_hit);
                rx - 4.0
            };

            // Изменить
            cursor_x = self.draw_row_icon_btn(
                fs, l, &lg, ra, rr, cursor_x, mid, ICON_EDIT, PmHit::EditEntry(id), anim_id(41, key, 0), false, g.fade, dt,
            );
            // Показать/скрыть пароль
            let revealed = self.revealed_id == Some(id);
            cursor_x = self.draw_row_icon_btn(
                fs, l, &lg, ra, rr, cursor_x, mid, ICON_EYE, PmHit::RevealEntry(id), anim_id(42, key, 0), revealed, g.fade, dt,
            );
            // Копировать пароль (защищённый Win32 буфер)
            cursor_x = self.draw_row_icon_btn(
                fs, l, &lg, ra, rr, cursor_x, mid, ICON_COPY, PmHit::CopyPass(id), anim_id(43, key, 0), false, g.fade, dt,
            );

            // Кнопка «Вставить» (если запись подходит к текущей защищённой вкладке)
            if match_entry_to_page(&item.url, active_url) != MatchKind::None {
                let fl = self.p.label(fs, lang.pick("Вставить", "Fill"), 12.0, false);
                let fw = self.p.text_w(fl) + 20.0;
                let fh = 28.0;
                let fx = cursor_x - fw;
                let fy = mid - fh * 0.5;
                let f_a = l.pin(rr, ra, fx, fy);
                let f_br = l.pin(rr, f_a, fx + fw, fy + fh);
                let fhit = PmHit::FillEntry(id);
                let fhv = self.p.hover_anim(anim_id(44, key, 0), fhit, dt);
                let bg = mix(with_alpha(theme::ACCENT_DIM, 0.55), with_alpha(theme::ACCENT_DIM, 0.92), fhv);
                l.quad(fill(Place::new([fx, fy, fw, fh], f_a).far(f_br, f_br), fa(bg), 7.0).border(1.0, fa(with_alpha(theme::ACCENT, 0.45))));
                l.text(fl, f_a, (fx + fw * 0.5, mid), 0.5, lg.clip, fa(theme::TEXT));
                l.hit(cut([fx, fy, fw, fh]), fhit);
                cursor_x = fx - 8.0;
            }

            // ── Левая часть строки: заголовок, предупреждение и логин / раскрытый пароль ──
            let text_w = (cursor_x - g.cx - 8.0).max(60.0);
            let t_right = l.pin(rr, lg.l_top, g.cx + text_w, lg.top);
            let tclip = lg.text_clip(l, g.cx, text_w, g.ca, Some(t_right));

            let has_warn = store.audit.weak_ids.contains(&id)
                || store.audit.reused_ids.contains(&id)
                || store.audit.insecure_http_ids.contains(&id);
            let title_str = item.display_title().to_string();
            let tl = self.p.label(fs, &title_str, 13.5, true);
            l.text(tl, ra, (g.cx, mid - 10.0), 0.0, tclip, fa(theme::TEXT));
            if has_warn {
                let tw = self.p.text_w(tl);
                let wic = self.p.label_of(fs, ICON_WARN, 11.0, Font::Icon);
                l.text(wic, ra, (g.cx + tw + 8.0, mid - 10.0), 0.0, tclip, fa(WARN_AMBER));
            }

            let sub_str = if revealed {
                if item.username.is_empty() {
                    item.password.as_str().to_string()
                } else {
                    format!("{}  ·  {}", item.username, item.password.as_str())
                }
            } else {
                let host = item.display_host();
                match (item.username.is_empty(), host.is_empty()) {
                    (false, false) => format!("{}  ·  {host}", item.username),
                    (false, true) => item.username.clone(),
                    (true, false) => host,
                    (true, true) => "••••••••".into(),
                }
            };
            let sl = self.p.label(fs, &sub_str, 12.0, false);
            let sc = if revealed { theme::ACCENT } else { theme::TEXT_DIM };
            l.text(sl, ra, (g.cx, mid + 11.0), 0.0, tclip, fa(sc));

            // Клик по логину в левой части копирует логин (если он не пуст)
            if !item.username.is_empty() {
                l.hit(cut([g.cx, mid, text_w, ROW_H * 0.5]), PmHit::CopyUser(id));
            }

            y += ROW_H;
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Экран 4: Форма добавления / редактирования записи ───────────

    fn draw_edit_form(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PmHit>,
        g: &ChromeGeom,
        list_top: f32,
        lang: Lang,
        dt: f32,
    ) {
        let total = 416.0;
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);

        let y0 = lg.first_y + g.dy - self.p.scroll.value;
        let card_h = 398.0;
        let ca = l.pin(g.ca, lg.l_top, g.cx, y0);
        let cbr = l.pin(g.rg, ca, g.right, y0 + card_h);
        l.quad(fill(Place::new([g.cx, y0, g.cw, card_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

        let ix = g.cx + 16.0;
        let iw = g.cw - 32.0;

        let title_hdr = if self.edit.edit_id.is_some() {
            lang.pick("Редактирование записи", "Edit password")
        } else {
            lang.pick("Новая запись", "New password")
        };
        let hl = self.p.label(fs, title_hdr, 14.5, true);
        l.text(hl, ca, (ix, y0 + 22.0), 0.0, lg.clip, fa(theme::TEXT));

        let t_val = self.edit.title.clone();
        self.draw_input(fs, l, g, &lg, ca, [ix, y0 + 44.0, iw, 34.0], InputTarget::EditTitle, lang.pick("Название (например, GitHub)", "Title (e.g. GitHub)"), &t_val, None, dt);

        let u_val = self.edit.url.clone();
        self.draw_input(fs, l, g, &lg, ca, [ix, y0 + 90.0, iw, 34.0], InputTarget::EditUrl, lang.pick("Адрес сайта (https://...)", "Website URL (https://...)"), &u_val, None, dt);

        let usr_val = self.edit.username.clone();
        self.draw_input(fs, l, g, &lg, ca, [ix, y0 + 136.0, iw, 34.0], InputTarget::EditUser, lang.pick("Логин или e-mail", "Username or email"), &usr_val, None, dt);

        // Поле пароля + кнопка генерации справа
        let gen_w = 34.0;
        let pw_disp = masked_or_plain(self.edit.password.as_str(), self.edit.show_pass);
        self.draw_input(
            fs,
            l,
            g,
            &lg,
            ca,
            [ix, y0 + 182.0, iw - gen_w - 8.0, 34.0],
            InputTarget::EditPass,
            lang.pick("Пароль", "Password"),
            &pw_disp,
            Some(self.edit.show_pass),
            dt,
        );
        // Кнопка мгновенной генерации стойкого пароля
        let gx = ix + iw - gen_w;
        let gy = y0 + 182.0;
        let gr: R = [gx, gy, gen_w, 34.0];
        let ga = l.pin(g.rg, ca, gx, gy);
        let g_br = l.pin(g.rg, ga, gx + gen_w, gy + 34.0);
        let ghv = self.p.hover_anim(anim_id(46, 0, 0), PmHit::EditGeneratePass, dt);
        l.quad(
            fill(Place::new(gr, ga).far(g_br, g_br), fa(mix(theme::FIELD_BG, with_alpha(theme::ACCENT_DIM, 0.7), ghv)), 8.0)
                .border(1.0, fa(mix(CARD_BORDER, theme::ACCENT, ghv * 0.6))),
        );
        let gic = self.p.label_of(fs, ICON_REFRESH, 13.0, Font::Icon);
        l.text(gic, ga, (gx + gen_w * 0.5, gy + 17.0), 0.5, lg.clip, fa(mix(theme::ACCENT, [1.0; 4], ghv * 0.4)));
        l.hit(cut(gr), PmHit::EditGeneratePass);

        let edit_score = assess_password(self.edit.password.as_str());
        self.draw_strength_bar(fs, l, g, &lg, ca, ix, y0 + 224.0, iw, edit_score, lang);

        let n_val = self.edit.notes.clone();
        self.draw_input(fs, l, g, &lg, ca, [ix, y0 + 254.0, iw, 34.0], InputTarget::EditNotes, lang.pick("Заметка (необязательно)", "Notes (optional)"), &n_val, None, dt);

        self.draw_primary_button(
            fs,
            l,
            &lg,
            ca,
            [ix, y0 + 308.0, 160.0, 36.0],
            lang.pick("Сохранить", "Save"),
            PmHit::EditSave,
            true,
            anim_id(47, 0, 0),
            g.fade,
            dt,
        );
        self.draw_secondary_button(
            fs,
            l,
            &lg,
            ca,
            [ix + 172.0, y0 + 308.0, 120.0, 36.0],
            lang.pick("Отмена", "Cancel"),
            PmHit::EditCancel,
            anim_id(47, 1, 0),
            g.fade,
            dt,
        );

        let tip = self.p.label(
            fs,
            lang.pick("Tab — переключить поле · Enter — сохранить", "Tab — next field · Enter — save"),
            11.5,
            false,
        );
        l.text(tip, ca, (ix, y0 + 368.0), 0.0, lg.clip, fa(theme::TEXT_FAINT));

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Экран 5: Генератор паролей ───────────

    fn draw_generator(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PmHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &PasswordStore,
        lang: Lang,
        dt: f32,
    ) {
        let total = 415.0;
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);

        let y0 = lg.first_y + g.dy - self.p.scroll.value;

        // Карточка сгенерированного пароля
        let top_h = 130.0;
        let ca = l.pin(g.ca, lg.l_top, g.cx, y0);
        let cbr = l.pin(g.rg, ca, g.right, y0 + top_h);
        l.quad(fill(Place::new([g.cx, y0, g.cw, top_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

        let ix = g.cx + 16.0;
        let iw = g.cw - 32.0;
        let box_r: R = [ix, y0 + 16.0, iw, 38.0];
        let ba = l.pin(ca, ca, ix, y0 + 16.0);
        let b_br = l.pin(cbr, ba, ix + iw, y0 + 54.0);
        let bplace = Place::new(box_r, ba).far(b_br, b_br);
        l.quad(fill(bplace, fa(theme::FIELD_BG), 8.0).border(1.0, fa(with_alpha(theme::ACCENT_DIM, 0.6))));
        if let Some(pw_clip) = lg.clip_rect(l, [ix + 12.0, y0 + 16.0, (iw - 24.0).max(20.0), 38.0], ba, Some(b_br), Some(b_br)) {
            let pw_lab = self.p.label(fs, store.generated.as_str(), 14.5, true);
            l.text(pw_lab, ba, (ix + 12.0, y0 + 35.0), 0.0, pw_clip, fa(theme::TEXT));
        }

        let gen_score = assess_password(store.generated.as_str());
        self.draw_strength_bar(fs, l, g, &lg, ca, ix, y0 + 62.0, iw, gen_score, lang);

        self.draw_primary_button(
            fs,
            l,
            &lg,
            ca,
            [ix, y0 + 84.0, 170.0, 32.0],
            lang.pick("Копировать пароль", "Copy password"),
            PmHit::GenCopy,
            true,
            anim_id(50, 0, 0),
            g.fade,
            dt,
        );
        self.draw_secondary_button(
            fs,
            l,
            &lg,
            ca,
            [ix + 182.0, y0 + 84.0, 150.0, 32.0],
            lang.pick("Сгенерировать", "Regenerate"),
            PmHit::GenRefresh,
            anim_id(50, 1, 0),
            g.fade,
            dt,
        );

        // Карточка параметров генератора
        let y1 = y0 + top_h + 16.0;
        let opt_row_h = 48.0;
        let opt_h = opt_row_h * 5.0;
        let oa = l.pin(g.ca, ca, g.cx, y1);
        let obr = l.pin(g.rg, oa, g.right, y1 + opt_h);
        l.quad(fill(Place::new([g.cx, y1, g.cw, opt_h], oa).far(obr, obr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

        let rx_right = g.right - 14.0;
        // Строка 0: Длина пароля (stepper)
        {
            let mid = y1 + opt_row_h * 0.5;
            let ll = self.p.label(fs, lang.pick("Длина пароля", "Password length"), 13.5, false);
            l.text(ll, oa, (ix, mid), 0.0, lg.clip, fa(theme::TEXT));

            let b = 28.0;
            let by = mid - b * 0.5;
            let px = rx_right - b;
            let vx = px - 56.0;
            let mx = vx - b;
            let minus_on = store.gen_opts.length > 8;
            let plus_on = store.gen_opts.length < 64;

            for (x, sym, d, on) in [(mx, "−", -2, minus_on), (px, "+", 2, plus_on)] {
                let hit = PmHit::GenLenStep(d);
                let hv = if on { self.p.hover_anim(anim_id(51, (d + 4) as u64, 0), hit, dt) } else { 0.0 };
                let s_a = l.pin(obr, oa, x, by);
                l.quad(fill(Place::new([x, by, b, b], s_a), fa(mix(theme::FIELD_BG, theme::TAB_HOVER, hv)), 7.0).border(1.0, fa(CARD_BORDER)));
                let sl = self.p.label(fs, sym, 14.0, false);
                let sc = if on { mix(theme::TEXT_DIM, theme::TEXT, hv) } else { theme::TEXT_FAINT };
                l.text(sl, s_a, (x + b * 0.5, mid), 0.5, lg.clip, fa(sc));
                if on {
                    l.hit(cut([x, by, b, b]), hit);
                }
            }
            let val_str = store.gen_opts.length.to_string();
            let vl = self.p.label(fs, &val_str, 13.5, true);
            l.text(vl, obr, (vx + 28.0, mid), 0.5, lg.clip, fa(theme::TEXT));
        }

        let toggles = [
            (lang.pick("Заглавные буквы (A–Z)", "Uppercase letters (A–Z)"), store.gen_opts.upper, PmHit::GenToggleUpper, 1u64),
            (lang.pick("Строчные буквы (a–z)", "Lowercase letters (a–z)"), store.gen_opts.lower, PmHit::GenToggleLower, 2),
            (lang.pick("Цифры (0–9)", "Digits (0–9)"), store.gen_opts.digits, PmHit::GenToggleDigits, 3),
            (lang.pick("Спецсимволы (!@#$%)", "Special symbols (!@#$%)"), store.gen_opts.symbols, PmHit::GenToggleSymbols, 4),
        ];
        for (idx, (label, on, hit, key)) in toggles.into_iter().enumerate() {
            let ry = y1 + (idx + 1) as f32 * opt_row_h;
            let ra = l.pin(g.ca, oa, g.cx, ry);
            let rr = l.pin(g.rg, ra, g.right, ry);
            l.quad(fill(Place::new([ix, ry, iw, 1.0], ra).far_x(rr), fa(DIVIDER), 0.0));
            let mid = ry + opt_row_h * 0.5;
            let tl = self.p.label(fs, label, 13.5, false);
            l.text(tl, ra, (ix, mid), 0.0, lg.clip, fa(theme::TEXT));
            let hit_r = cut([g.cx, ry, g.cw, opt_row_h]);
            self.p.draw_toggle(l, 52, key, on, hit, hit_r, rx_right, mid, ra, rr, lg.vc, g.fade, dt);
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Экран 6: Аудит безопасности и смена мастер-пароля ───────────

    fn draw_security(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PmHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &PasswordStore,
        lang: Lang,
        dt: f32,
    ) {
        let mut issue_rows: Vec<(u64, String, String, Rgba)> = Vec::new();
        for &id in &store.audit.weak_ids {
            if let Some(e) = store.entries.iter().find(|e| e.id == id) {
                issue_rows.push((
                    id,
                    e.display_title().to_string(),
                    lang.pick("Слабый пароль — рекомендуется заменить", "Weak password — replace it").into(),
                    ERR_RED,
                ));
            }
        }
        for &id in &store.audit.reused_ids {
            if let Some(e) = store.entries.iter().find(|e| e.id == id) {
                issue_rows.push((
                    id,
                    e.display_title().to_string(),
                    lang.pick("Повторяющийся пароль на нескольких сайтах", "Reused password across multiple sites").into(),
                    WARN_AMBER,
                ));
            }
        }
        for &id in &store.audit.insecure_http_ids {
            if let Some(e) = store.entries.iter().find(|e| e.id == id) {
                issue_rows.push((
                    id,
                    e.display_title().to_string(),
                    lang.pick("Незашифрованный адрес HTTP (автозаполнение отключено)", "Insecure HTTP URL (autofill disabled)").into(),
                    WARN_AMBER,
                ));
            }
        }

        let summary_h = 128.0;
        let show_two_row_auth = !self.changing_master
            && (store.vault_auth == VaultAuth::WindowsHello || store.win_hello.is_available());
        let master_h = if self.changing_master {
            226.0
        } else if show_two_row_auth {
            106.0
        } else {
            70.0
        };
        let issues_h = if issue_rows.is_empty() { 0.0 } else { 28.0 + issue_rows.len() as f32 * 58.0 };
        let total = summary_h + 14.0 + master_h + if issues_h > 0.0 { 16.0 + issues_h } else { 0.0 } + 16.0;

        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);

        let y0 = lg.first_y + g.dy - self.p.scroll.value;
        let ix = g.cx + 16.0;
        let iw = g.cw - 32.0;

        // 1. Карточка оценки безопасности
        let ca = l.pin(g.ca, lg.l_top, g.cx, y0);
        let cbr = l.pin(g.rg, ca, g.right, y0 + summary_h);
        l.quad(fill(Place::new([g.cx, y0, g.cw, summary_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

        let score = store.audit.score;
        let score_c = if score >= 80 { GOOD_GREEN } else if score >= 50 { WARN_AMBER } else { ERR_RED };
        let score_title = match lang {
            Lang::Ru => format!("Оценка безопасности: {score}%"),
            Lang::En => format!("Security score: {score}%"),
        };
        let sl = self.p.label(fs, &score_title, 15.0, true);
        l.text(sl, ca, (ix, y0 + 24.0), 0.0, lg.clip, fa(score_c));

        // Полоска оценки
        let bar_y = y0 + 44.0;
        l.quad(fill(Place::new([ix, bar_y, iw, 6.0], ca), fa(theme::FIELD_BG), 3.0));
        let fill_w = (iw * score as f32 / 100.0).max(4.0);
        l.quad(fill(Place::new([ix, bar_y, fill_w, 6.0], ca), fa(score_c), 3.0));

        let stats = match lang {
            Lang::Ru => format!(
                "Слабых: {}   ·   Повторов: {}   ·   HTTP: {}",
                store.audit.weak_ids.len(),
                store.audit.reused_ids.len(),
                store.audit.insecure_http_ids.len()
            ),
            Lang::En => format!(
                "Weak: {}   ·   Reused: {}   ·   HTTP: {}",
                store.audit.weak_ids.len(),
                store.audit.reused_ids.len(),
                store.audit.insecure_http_ids.len()
            ),
        };
        let stl = self.p.label(fs, &stats, 12.5, false);
        l.text(stl, ca, (ix, y0 + 74.0), 0.0, lg.clip, fa(theme::TEXT));

        let crypto_desc = match store.vault_auth {
            VaultAuth::WindowsHello => {
                #[cfg(target_os = "macos")]
                {
                    lang.pick(
                        "Защита: Touch ID / macOS · Keychain + AES-256-GCM · скрытый буфер",
                        "Protection: Touch ID / macOS · Keychain + AES-256-GCM · concealed clipboard",
                    )
                }
                #[cfg(not(target_os = "macos"))]
                {
                    lang.pick(
                        "Защита: ПИН-код Windows (Windows Hello) · DPAPI + AES-256-GCM · без истории Win+V",
                        "Protection: Windows PIN (Windows Hello) · DPAPI + AES-256-GCM · hidden from Win+V",
                    )
                }
            }
            VaultAuth::MasterPassword => {
                #[cfg(target_os = "macos")]
                {
                    lang.pick(
                        "Защита: Argon2id (64 МБ, t=3) · AES-256-GCM · скрытый буфер macOS",
                        "Protection: Argon2id (64 MiB, t=3) · AES-256-GCM · concealed clipboard",
                    )
                }
                #[cfg(not(target_os = "macos"))]
                {
                    lang.pick(
                        "Защита: Argon2id (64 МБ, t=3) · AES-256-GCM (CNG) · без истории Win+V",
                        "Protection: Argon2id (64 MiB, t=3) · AES-256-GCM (CNG) · hidden from Win+V",
                    )
                }
            }
        };
        let crypto_info = self.p.label(fs, crypto_desc, 11.5, false);
        l.text(crypto_info, ca, (ix, y0 + 102.0), 0.0, lg.clip, fa(theme::TEXT_FAINT));

        // 2. Карточка способа защиты хранилища (ПИН-код Windows / мастер-пароль)
        let y1 = y0 + summary_h + 14.0;
        let ma = l.pin(g.ca, ca, g.cx, y1);
        let mbr = l.pin(g.rg, ma, g.right, y1 + master_h);
        l.quad(fill(Place::new([g.cx, y1, g.cw, master_h], ma).far(mbr, mbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

        let (m_title, m_sub) = match store.vault_auth {
            VaultAuth::WindowsHello => (
                #[cfg(target_os = "macos")]
                lang.pick("Вход через Touch ID / macOS", "Touch ID / macOS protection"),
                #[cfg(not(target_os = "macos"))]
                lang.pick("Вход по ПИН-коду Windows", "Windows PIN protection"),
                lang.pick(
                    "Отдельный мастер-пароль не нужен · можно переключиться на мастер-пароль",
                    "No separate master password needed · you can switch to a master password",
                ),
            ),
            VaultAuth::MasterPassword if store.win_hello.is_available() => (
                lang.pick("Мастер-пароль", "Master password"),
                #[cfg(target_os = "macos")]
                lang.pick(
                    "Можно сменить пароль или перейти на вход через Touch ID",
                    "Change your password or switch to unlocking with Touch ID",
                ),
                #[cfg(not(target_os = "macos"))]
                lang.pick(
                    "Можно сменить пароль или перейти на вход по ПИН-коду Windows",
                    "Change your password or switch to unlocking with your Windows PIN",
                ),
            ),
            VaultAuth::MasterPassword => (
                lang.pick("Мастер-пароль", "Master password"),
                lang.pick(
                    "Перешифровывает хранилище с новой солью и ключом",
                    "Re-encrypts the vault with a fresh salt and key",
                ),
            ),
        };
        let ml = self.p.label(fs, m_title, 13.5, true);
        l.text(ml, ma, (ix, y1 + 24.0), 0.0, lg.clip, fa(theme::TEXT));
        let msub = self.p.label(fs, m_sub, 12.0, false);
        l.text(msub, ma, (ix, y1 + 46.0), 0.0, lg.clip, fa(theme::TEXT_DIM));

        if !self.changing_master {
            match store.vault_auth {
                VaultAuth::WindowsHello => {
                    let btxt = lang.pick("Задать мастер-пароль", "Set master password");
                    let bl = self.p.label(fs, btxt, 12.5, false);
                    let bw = (self.p.text_w(bl) + 28.0).clamp(160.0, iw);
                    self.draw_secondary_button(
                        fs,
                        l,
                        &lg,
                        ma,
                        [ix, y1 + 64.0, bw, 30.0],
                        btxt,
                        PmHit::ToggleChangeMaster,
                        anim_id(60, 0, 0),
                        g.fade,
                        dt,
                    );
                }
                VaultAuth::MasterPassword if store.win_hello.is_available() => {
                    #[cfg(target_os = "macos")]
                    let b1_txt = lang.pick("Перейти на Touch ID", "Switch to Touch ID");
                    #[cfg(not(target_os = "macos"))]
                    let b1_txt = lang.pick("Перейти на ПИН-код Windows", "Switch to Windows PIN");
                    let b2_txt = lang.pick("Сменить пароль", "Change password");
                    let l1 = self.p.label(fs, b1_txt, 12.5, true);
                    let l2 = self.p.label(fs, b2_txt, 12.5, false);
                    let w1 = (self.p.text_w(l1) + 28.0).clamp(180.0, iw);
                    let w2 = (self.p.text_w(l2) + 24.0).clamp(120.0, (iw - w1 - 10.0).max(110.0));
                    self.draw_primary_button(
                        fs,
                        l,
                        &lg,
                        ma,
                        [ix, y1 + 64.0, w1, 30.0],
                        b1_txt,
                        PmHit::SwitchToWinHello,
                        !store.busy,
                        anim_id(60, 3, 0),
                        g.fade,
                        dt,
                    );
                    if w1 + 10.0 + w2 <= iw {
                        self.draw_secondary_button(
                            fs,
                            l,
                            &lg,
                            ma,
                            [ix + w1 + 10.0, y1 + 64.0, w2, 30.0],
                            b2_txt,
                            PmHit::ToggleChangeMaster,
                            anim_id(60, 0, 0),
                            g.fade,
                            dt,
                        );
                    }
                }
                VaultAuth::MasterPassword => {
                    self.draw_secondary_button(
                        fs,
                        l,
                        &lg,
                        mbr,
                        [g.right - 146.0, y1 + 19.0, 130.0, 32.0],
                        lang.pick("Сменить", "Change"),
                        PmHit::ToggleChangeMaster,
                        anim_id(60, 0, 0),
                        g.fade,
                        dt,
                    );
                }
            }
        } else {
            let p1 = masked_or_plain(self.change_pass.as_str(), self.change_show);
            self.draw_input(
                fs, l, g, &lg, ma, [ix, y1 + 68.0, iw, 34.0], InputTarget::ChangePass,
                lang.pick("Новый мастер-пароль (минимум 8 символов)", "New master password (at least 8 chars)"),
                &p1, Some(self.change_show), dt,
            );
            let ch_score = assess_password(self.change_pass.as_str());
            self.draw_strength_bar(fs, l, g, &lg, ma, ix, y1 + 108.0, iw, ch_score, lang);
            let p2 = masked_or_plain(self.change_confirm.as_str(), self.change_show);
            self.draw_input(
                fs, l, g, &lg, ma, [ix, y1 + 132.0, iw, 34.0], InputTarget::ChangeConfirm,
                lang.pick("Повторите новый мастер-пароль", "Confirm new master password"),
                &p2, None, dt,
            );
            self.draw_primary_button(
                fs, l, &lg, ma, [ix, y1 + 178.0, 160.0, 34.0],
                lang.pick("Применить", "Apply"), PmHit::SubmitChangeMaster, !store.busy, anim_id(60, 1, 0), g.fade, dt,
            );
            self.draw_secondary_button(
                fs, l, &lg, ma, [ix + 172.0, y1 + 178.0, 110.0, 34.0],
                lang.pick("Отмена", "Cancel"), PmHit::CancelChangeMaster, anim_id(60, 2, 0), g.fade, dt,
            );
        }

        // 3. Список найденных проблем
        if !issue_rows.is_empty() {
            let y2 = y1 + master_h + 16.0;
            let ih_a = l.pin(g.ca, ma, g.cx, y2);
            let head = self.p.label(
                fs,
                lang.pick("Требуют внимания", "Needs attention"),
                12.5,
                true,
            );
            l.text(head, ih_a, (g.cx + 2.0, y2 + 10.0), 0.0, lg.clip, fa(theme::TEXT_DIM));

            let mut ry = y2 + 28.0;
            for (idx, (id, title, reason, color)) in issue_rows.into_iter().enumerate() {
                let rh = 54.0;
                if ry >= lg.bottom {
                    break;
                }
                if ry + rh <= lg.top {
                    ry += rh + 4.0;
                    continue;
                }
                let ra = l.pin(g.ca, ih_a, g.cx, ry);
                let rbr = l.pin(g.rg, ra, g.right, ry + rh);
                l.quad(fill(Place::new([g.cx, ry, g.cw, rh], ra).far(rbr, rbr), fa(CARD_BG), 8.0).border(1.0, fa(with_alpha(color, 0.25))));
                let issue_w = (g.right - 122.0 - ix).max(60.0);
                let issue_r = l.pin(rbr, lg.l_top, ix + issue_w, lg.top);
                let issue_clip = lg.text_clip(l, ix, issue_w, ra, Some(issue_r));
                let tl = self.p.label(fs, &title, 13.0, true);
                l.text(tl, ra, (ix, ry + 18.0), 0.0, issue_clip, fa(theme::TEXT));
                let rl = self.p.label(fs, &reason, 11.5, false);
                l.text(rl, ra, (ix, ry + 37.0), 0.0, issue_clip, fa(color));
                self.draw_secondary_button(
                    fs,
                    l,
                    &lg,
                    rbr,
                    [g.right - 114.0, ry + 12.0, 100.0, 30.0],
                    lang.pick("Исправить", "Fix"),
                    PmHit::EditEntry(id),
                    anim_id(61, idx as u64, id & 0xFF_FFFF),
                    g.fade,
                    dt,
                );
                ry += rh + 4.0;
            }
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Экран 7: Импорт и экспорт (.vpm с паролем + .csv из браузеров) ───────────

    fn draw_import_export(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PmHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &PasswordStore,
        lang: Lang,
        dt: f32,
    ) {
        let c1_h = 228.0;
        let c2_h = 196.0;
        let c3_h = 128.0;
        let total = c1_h + 14.0 + c2_h + 14.0 + c3_h + 18.0;
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);

        let y0 = lg.first_y + g.dy - self.p.scroll.value;
        let ix = g.cx + 16.0;
        let iw = g.cw - 32.0;

        // ── Карточка 1: Экспорт файла с паролем (.vpm) ──
        let a1 = l.pin(g.ca, lg.l_top, g.cx, y0);
        let b1 = l.pin(g.rg, a1, g.right, y0 + c1_h);
        l.quad(fill(Place::new([g.cx, y0, g.cw, c1_h], a1).far(b1, b1), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

        let eic = self.p.label_of(fs, ICON_EXPORT, 14.0, Font::Icon);
        l.text(eic, a1, (ix, y0 + 22.0), 0.0, lg.clip, fa(theme::ACCENT));
        let eh = self.p.label(fs, lang.pick("Экспорт файла с паролем (.vpm)", "Export password-protected file (.vpm)"), 14.0, true);
        l.text(eh, a1, (ix + 22.0, y0 + 22.0), 0.0, lg.clip, fa(theme::TEXT));
        let esub = self.p.label(
            fs,
            lang.pick(
                "Зашифрованная копия (Argon2id + AES-256-GCM) с отдельным паролем файла",
                "Encrypted backup (Argon2id + AES-256-GCM) protected with its own file password",
            ),
            12.0,
            false,
        );
        l.text(esub, a1, (ix, y0 + 44.0), 0.0, lg.clip, fa(theme::TEXT_DIM));

        let ep1 = masked_or_plain(self.export_pass.as_str(), self.export_show);
        self.draw_input(
            fs, l, g, &lg, a1, [ix, y0 + 66.0, iw, 34.0], InputTarget::ExportPass,
            lang.pick("Пароль для шифрования файла (минимум 8 символов)", "File encryption password (at least 8 chars)"),
            &ep1, Some(self.export_show), dt,
        );
        let exp_score = assess_password(self.export_pass.as_str());
        self.draw_strength_bar(fs, l, g, &lg, a1, ix, y0 + 106.0, iw, exp_score, lang);

        let ep2 = masked_or_plain(self.export_confirm.as_str(), self.export_show);
        self.draw_input(
            fs, l, g, &lg, a1, [ix, y0 + 132.0, iw, 34.0], InputTarget::ExportConfirm,
            lang.pick("Повторите пароль файла", "Confirm file password"),
            &ep2, None, dt,
        );

        let exp_btn = match lang {
            Lang::Ru => format!("Экспортировать ({})", store.entries.len()),
            Lang::En => format!("Export ({})", store.entries.len()),
        };
        self.draw_primary_button(
            fs, l, &lg, a1, [ix, y0 + 178.0, 210.0, 34.0],
            &exp_btn, PmHit::ExportEncrypted, !store.busy, anim_id(70, 0, 0), g.fade, dt,
        );

        // ── Карточка 2: Импорт файла с паролем (.vpm / .vlt) ──
        let y1 = y0 + c1_h + 14.0;
        let a2 = l.pin(g.ca, a1, g.cx, y1);
        let b2 = l.pin(g.rg, a2, g.right, y1 + c2_h);
        l.quad(fill(Place::new([g.cx, y1, g.cw, c2_h], a2).far(b2, b2), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

        let iic = self.p.label_of(fs, ICON_IMPORT, 14.0, Font::Icon);
        l.text(iic, a2, (ix, y1 + 22.0), 0.0, lg.clip, fa(theme::ACCENT));
        let ih = self.p.label(fs, lang.pick("Импорт файла с паролем (.vpm)", "Import password-protected file (.vpm)"), 14.0, true);
        l.text(ih, a2, (ix + 22.0, y1 + 22.0), 0.0, lg.clip, fa(theme::TEXT));
        let isub = self.p.label(
            fs,
            lang.pick(
                "Выберите файл .vpm или резервную копию .vlt и введите его пароль",
                "Choose a .vpm export or .vlt backup and enter its password",
            ),
            12.0,
            false,
        );
        l.text(isub, a2, (ix, y1 + 44.0), 0.0, lg.clip, fa(theme::TEXT_DIM));

        self.draw_secondary_button(
            fs, l, &lg, a2, [ix, y1 + 66.0, 176.0, 32.0],
            lang.pick("Выбрать файл .vpm", "Choose .vpm file"), PmHit::PickEncryptedImport, anim_id(71, 0, 0), g.fade, dt,
        );
        let file_label = match self.import_path.as_ref().and_then(|p| p.file_name()).and_then(|n| n.to_str()) {
            Some(name) => name.to_string(),
            None => lang.pick("Файл не выбран", "No file selected").into(),
        };
        let file_x = ix + 188.0;
        let file_w = (ix + iw - file_x).max(40.0);
        let file_r = l.pin(b2, lg.l_top, file_x + file_w, lg.top);
        let file_clip = lg.text_clip(l, file_x, file_w, a2, Some(file_r));
        let fl = self.p.label(fs, &file_label, 12.0, false);
        let fc = if self.import_path.is_some() { theme::TEXT } else { theme::TEXT_FAINT };
        l.text(fl, a2, (file_x, y1 + 82.0), 0.0, file_clip, fa(fc));

        let ip = masked_or_plain(self.import_pass.as_str(), self.import_show);
        self.draw_input(
            fs, l, g, &lg, a2, [ix, y1 + 108.0, iw, 34.0], InputTarget::ImportPass,
            lang.pick("Пароль выбранного файла", "Password for selected file"),
            &ip, Some(self.import_show), dt,
        );

        self.draw_primary_button(
            fs, l, &lg, a2, [ix, y1 + 152.0, 240.0, 34.0],
            lang.pick("Расшифровать и импортировать", "Decrypt & import"),
            PmHit::SubmitEncryptedImport,
            !store.busy && self.import_path.is_some(),
            anim_id(71, 1, 0),
            g.fade,
            dt,
        );

        // ── Карточка 3: Импорт из других браузеров (.csv) ──
        let y2 = y1 + c2_h + 14.0;
        let a3 = l.pin(g.ca, a2, g.cx, y2);
        let b3 = l.pin(g.rg, a3, g.right, y2 + c3_h);
        l.quad(fill(Place::new([g.cx, y2, g.cw, c3_h], a3).far(b3, b3), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

        let kic = self.p.label_of(fs, ICON_KEY, 14.0, Font::Icon);
        l.text(kic, a3, (ix, y2 + 22.0), 0.0, lg.clip, fa(theme::ACCENT));
        let ch = self.p.label(fs, lang.pick("Импорт из других браузеров (.csv)", "Import from other browsers (.csv)"), 14.0, true);
        l.text(ch, a3, (ix + 22.0, y2 + 22.0), 0.0, lg.clip, fa(theme::TEXT));
        let csub = self.p.label(
            fs,
            lang.pick(
                "Chrome, Edge, Firefox, Яндекс Браузер, Brave, Opera, Safari, Bitwarden, KeePassXC",
                "Chrome, Edge, Firefox, Yandex, Brave, Opera, Safari, Bitwarden, KeePassXC",
            ),
            12.0,
            false,
        );
        l.text(csub, a3, (ix, y2 + 44.0), 0.0, lg.clip, fa(theme::TEXT_DIM));

        self.draw_secondary_button(
            fs, l, &lg, a3, [ix, y2 + 64.0, 230.0, 32.0],
            lang.pick("Выбрать CSV-файл браузера", "Choose browser CSV file"),
            PmHit::ImportBrowserCsv,
            anim_id(72, 0, 0),
            g.fade,
            dt,
        );
        let ctip = self.p.label(
            fs,
            lang.pick(
                "Совет: после импорта удалите незашифрованный CSV-файл с диска.",
                "Tip: delete the unencrypted CSV file from disk right after importing.",
            ),
            11.5,
            false,
        );
        l.text(ctip, a3, (ix, y2 + 110.0), 0.0, lg.clip, fa(WARN_AMBER));

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Вспомогательные элементы управления ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_row_icon_btn(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PmHit>,
        lg: &ListGeom,
        ra: usize,
        rr: usize,
        right_edge: f32,
        mid: f32,
        glyph: &str,
        hit: PmHit,
        aid: u64,
        active: bool,
        fade: f32,
        dt: f32,
    ) -> f32 {
        let fa = |c: Rgba| with_alpha(c, fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);
        let b = 30.0;
        let x = right_edge - b;
        let y = mid - b * 0.5;
        let a = l.pin(rr, ra, x, y);
        let hv = self.p.hover_anim(aid, hit, dt);
        if hv > 0.001 || active {
            let bg = if active {
                with_alpha(theme::ACCENT_DIM, 0.55 + 0.25 * hv)
            } else {
                with_alpha(theme::HOVER, hv * 1.5)
            };
            l.quad(fill(Place::new([x, y, b, b], a), fa(bg), 8.0));
        }
        let ic = self.p.label_of(fs, glyph, 13.0, Font::Icon);
        let c = if active { theme::ACCENT } else { mix(theme::TEXT_DIM, theme::TEXT, hv) };
        l.text(ic, a, (x + b * 0.5, mid), 0.5, lg.clip, fa(c));
        l.hit(cut([x, y, b, b]), hit);
        x - 4.0
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_input(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PmHit>,
        g: &ChromeGeom,
        lg: &ListGeom,
        parent_a: usize,
        r: R,
        target: InputTarget,
        placeholder: &str,
        value: &str,
        eye_state: Option<bool>,
        dt: f32,
    ) {
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |rect: R| vcut(rect, lg.top, lg.bottom);

        let a = l.pin(parent_a, parent_a, r[0], r[1]);
        let br = l.pin(g.rg, a, r[0] + r[2], r[1] + r[3]);
        let place = Place::new(r, a).far(br, br);
        let focused = self.focus == target;
        let hit = PmHit::Input(target);
        let hv = self.p.hover_anim(anim_id(80, target as u64, 0), hit, dt);
        let act = self.p.anim(anim_id(80, target as u64, 1), focused as u8 as f32, crate::anim::FAST, dt);
        let bg = mix(theme::FIELD_BG, theme::FIELD_BG_FOCUS, act);
        let border = mix(mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.7), hv), theme::ACCENT, act * 0.75);
        l.quad(fill(place, fa(bg), 8.0).border(1.0, fa(border)));

        let eye_w = if eye_state.is_some() { 32.0 } else { 0.0 };
        l.hit(cut([r[0], r[1], r[2] - eye_w, r[3]]), hit);

        let mid = r[1] + r[3] * 0.5;
        let tx = r[0] + 12.0;
        let text_w = (r[2] - 24.0 - eye_w).max(24.0);
        let text_end = tx + text_w - 2.0;
        if let Some(tclip) = lg.clip_rect(l, [tx, r[1], text_w, r[3]], a, Some(br), Some(br)) {
            if value.is_empty() {
                let ph = self.p.label(fs, placeholder, 12.5, false);
                l.text(ph, a, (tx, mid), 0.0, tclip, fa(theme::TEXT_FAINT));
                if focused {
                    l.quad(fill(Place::new([tx, mid - 8.0, 1.5, 16.0], a), fa(with_alpha(theme::ACCENT, 0.9)), 0.75));
                }
            } else {
                let vl = self.p.label(fs, value, 12.5, false);
                let vw_log = self.p.text_w(vl);
                if tx + vw_log <= text_end {
                    let qa = l.pin(a, a, tx, mid);
                    l.text(vl, qa, (tx, mid), 0.0, tclip, fa(theme::TEXT));
                    if focused {
                        let caret = l.shift(qa, vw_log * self.p.scale, self.p.scale);
                        l.quad(fill(Place::new([l.x(caret) + 1.0, mid - 8.0, 1.5, 16.0], caret), fa(with_alpha(theme::ACCENT, 0.9)), 0.75));
                    }
                } else {
                    let qa = l.pin(br, a, text_end, mid);
                    l.text(vl, qa, (text_end, mid), 1.0, tclip, fa(theme::TEXT));
                    if focused {
                        l.quad(fill(Place::new([text_end + 1.0, mid - 8.0, 1.5, 16.0], qa), fa(with_alpha(theme::ACCENT, 0.9)), 0.75));
                    }
                }
            }
        }

        if let Some(shown) = eye_state {
            let er: R = [r[0] + r[2] - 30.0, r[1] + 3.0, 26.0, r[3] - 6.0];
            let ea = l.pin(br, a, er[0], er[1]);
            let ehit = PmHit::ToggleMask(target);
            let ehv = self.p.hover_anim(anim_id(81, target as u64, 0), ehit, dt);
            if ehv > 0.001 {
                l.quad(fill(Place::new(er, ea), fa(with_alpha(theme::HOVER, ehv * 1.4)), 6.0));
            }
            let eic = self.p.label_of(fs, ICON_EYE, 12.0, Font::Icon);
            let ec = if shown { theme::ACCENT } else { mix(theme::TEXT_FAINT, theme::TEXT, ehv) };
            l.text(eic, ea, (er[0] + er[2] * 0.5, mid), 0.5, lg.clip, fa(ec));
            l.hit(cut(er), ehit);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_strength_bar(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PmHit>,
        _g: &ChromeGeom,
        lg: &ListGeom,
        parent_a: usize,
        x: f32,
        y: f32,
        w: f32,
        sc: crypto::PasswordScore,
        lang: Lang,
    ) {
        let (frac, color, label) = match sc.strength {
            Strength::Empty => (0.0, theme::TEXT_FAINT, lang.pick("Стойкость пароля", "Password strength").to_string()),
            Strength::Weak => (0.25, ERR_RED, match lang {
                Lang::Ru => format!("Слабый · {} бит", sc.entropy_bits),
                Lang::En => format!("Weak · {} bits", sc.entropy_bits),
            }),
            Strength::Fair => (0.50, WARN_AMBER, match lang {
                Lang::Ru => format!("Средний · {} бит", sc.entropy_bits),
                Lang::En => format!("Fair · {} bits", sc.entropy_bits),
            }),
            Strength::Good => (0.78, theme::ACCENT, match lang {
                Lang::Ru => format!("Хороший · {} бит", sc.entropy_bits),
                Lang::En => format!("Good · {} bits", sc.entropy_bits),
            }),
            Strength::Strong => (1.0, GOOD_GREEN, match lang {
                Lang::Ru => format!("Надёжный · {} бит", sc.entropy_bits),
                Lang::En => format!("Strong · {} bits", sc.entropy_bits),
            }),
        };
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let bar_w = (w - 150.0).max(80.0);
        l.quad(fill(Place::new([x, y + 4.0, bar_w, 4.0], parent_a), theme::FIELD_BG, 2.0));
        if frac > 0.0 {
            l.quad(fill(Place::new([x, y + 4.0, (bar_w * frac).max(6.0), 4.0], parent_a), color, 2.0));
        }
        let tl = self.p.label(fs, &label, 11.5, false);
        l.text(tl, parent_a, (x + bar_w + 10.0, y + 6.0), 0.0, lg.clip, color);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_primary_button(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PmHit>,
        lg: &ListGeom,
        parent_a: usize,
        r: R,
        text: &str,
        hit: PmHit,
        enabled: bool,
        aid: u64,
        fade: f32,
        dt: f32,
    ) {
        let fa = |c: Rgba| with_alpha(c, fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |rect: R| vcut(rect, lg.top, lg.bottom);
        let a = l.pin(parent_a, parent_a, r[0], r[1]);
        let hv = if enabled { self.p.hover_anim(aid, hit, dt) } else { 0.0 };
        let (bg, border, tc) = if enabled {
            (
                mix(with_alpha(theme::ACCENT_DIM, 0.72), theme::ACCENT, hv * 0.45),
                mix(with_alpha(theme::ACCENT, 0.45), theme::ACCENT, hv * 0.8),
                mix(theme::TEXT, [1.0; 4], hv * 0.5),
            )
        } else {
            (theme::FIELD_BG, CARD_BORDER, theme::TEXT_FAINT)
        };
        l.quad(fill(Place::new(r, a), fa(bg), 8.0).border(1.0, fa(border)));
        let lab = self.p.label(fs, text, 12.5, true);
        l.text(lab, a, (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5), 0.5, lg.clip, fa(tc));
        if enabled {
            l.hit(cut(r), hit);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_secondary_button(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PmHit>,
        lg: &ListGeom,
        parent_a: usize,
        r: R,
        text: &str,
        hit: PmHit,
        aid: u64,
        fade: f32,
        dt: f32,
    ) {
        let fa = |c: Rgba| with_alpha(c, fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |rect: R| vcut(rect, lg.top, lg.bottom);
        let a = l.pin(parent_a, parent_a, r[0], r[1]);
        let hv = self.p.hover_anim(aid, hit, dt);
        let bg = mix(theme::FIELD_BG, theme::TAB_HOVER, hv);
        let border = mix(CARD_BORDER, with_alpha(theme::ACCENT, 0.45), hv);
        l.quad(fill(Place::new(r, a), fa(bg), 8.0).border(1.0, fa(border)));
        let lab = self.p.label(fs, text, 12.5, false);
        l.text(lab, a, (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5), 0.5, lg.clip, fa(mix(theme::TEXT_DIM, theme::TEXT, 0.5 + 0.5 * hv)));
        l.hit(cut(r), hit);
    }

    pub fn build<'a>(&'a self, bg: &mut Vec<Quad>, texts: &mut Vec<Text<'a>>) -> [u32; 4] {
        self.p.build(bg, texts)
    }
}

fn masked_or_plain(s: &str, show: bool) -> String {
    if show {
        s.to_string()
    } else {
        "•".repeat(s.chars().count())
    }
}

fn push_plain(target: &mut String, text: &str) {
    let cur = target.chars().count();
    let take = INPUT_MAX.saturating_sub(cur);
    if take > 0 {
        let add: String = text.chars().take(take).collect();
        target.push_str(&add);
    }
}

fn push_secret(target: &mut SecretString, text: &str) {
    let cur = target.as_str().chars().count();
    let take = INPUT_MAX.saturating_sub(cur);
    if take > 0 {
        let add: String = text.chars().take(take).collect();
        target.push_str(&add);
    }
}

fn pop_plain(target: &mut String, word: bool) {
    if word {
        let t = target.trim_end().len();
        target.truncate(target[..t].rfind(' ').map_or(0, |i| i + 1));
    } else {
        target.pop();
    }
}

fn pop_secret(target: &mut SecretString, word: bool) {
    if word {
        target.pop_word();
    } else {
        target.pop_char();
    }
}

// ─────────── Тесты ───────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{Argon2Params, SecretKey};
    use crate::gfx;

    #[test]
    fn sidebar_titles_fit_and_all_states_render_cleanly() {
        let mut fs = gfx::make_font_system();
        let mut ui = PasswordsUi::new();
        let max_side_w = SIDE - 48.0;

        for lang in Lang::ALL {
            for title in section_titles(lang) {
                let lab = ui.p.label(&mut fs, title, 13.5, false);
                let w = ui.p.text_w(lab);
                assert!(w <= max_side_w, "section {title:?} ({lang:?}) too wide: {w:.1} > {max_side_w:.1}");
            }
        }

        // 1. Setup screen (с Windows PIN и без него)
        let mut store = PasswordStore::new();
        store.status = VaultStatus::NotCreated;
        for avail in [HelloAvailability::Available, HelloAvailability::Unavailable, HelloAvailability::Unknown] {
            store.win_hello = avail;
            ui.open(&store, false, Duration::from_secs(60), Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com", Lang::Ru, (1280.0, 800.0));
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            let bounds = ui.build(&mut bg, &mut texts);
            assert!(bounds[2] > 0 && !bg.is_empty() && !texts.is_empty());
        }

        // 2. Locked screen (MasterPassword + WindowsHello Available + WindowsHello Unavailable)
        store.status = VaultStatus::Locked;
        for (auth, avail) in [
            (VaultAuth::MasterPassword, HelloAvailability::Unavailable),
            (VaultAuth::WindowsHello, HelloAvailability::Available),
            (VaultAuth::WindowsHello, HelloAvailability::Unavailable),
        ] {
            store.vault_auth = auth;
            store.win_hello = avail;
            ui.open(&store, false, Duration::from_secs(60), Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com", Lang::En, (1280.0, 800.0));
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            assert!(!bg.is_empty());
        }

        // 3. Unlocked: все 5 разделов + форма редактирования
        let entry = VaultEntry {
            id: 1,
            title: "GitHub".into(),
            url: "https://github.com".into(),
            username: "dev@example.com".into(),
            password: SecretString::from("123456"),
            notes: String::new(),
            created_at: 100,
            updated_at: 100,
        };
        store.win_hello = HelloAvailability::Available;
        store.apply_unlocked(vec![entry], SecretKey::from_bytes([7u8; 32]), [9u8; 32], Argon2Params::DEFAULT);
        ui.open(&store, true, Duration::from_secs(60), Some(1.0));
        assert_eq!(ui.section(), 1); // автоматически открылся «Этот сайт»

        for sec in 0..SECTION_COUNT {
            ui.select_section(sec);
            ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com/login", Lang::Ru, (1280.0, 800.0));
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            assert!(!bg.is_empty() && !texts.is_empty(), "section {sec} rendered empty");
        }

        // Security section в режиме WindowsHello тоже рендерится корректно
        store.apply_switched_to_win_hello(SecretKey::from_bytes([8u8; 32]), [1u8; 32], vec![1, 2, 3]);
        ui.select_section(3);
        ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com/login", Lang::Ru, (1280.0, 800.0));
        {
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            assert!(!bg.is_empty() && !texts.is_empty());
        }

        // Переход в другие окна меню из боковой колонки (включая возврат в Параметры)
        let mut switched = Vec::new();
        for y in (450..660).step_by(4) {
            if let PmHit::SwitchMenu(k) = ui.hit((300.0, y as f32))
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
                MenuKind::Extensions,
                MenuKind::Cookies
            ]
        );
        assert!(matches!(
            ui.apply_hit(PmHit::SwitchMenu(MenuKind::Settings), &store, "", Lang::Ru),
            PmAction::SwitchMenu(MenuKind::Settings)
        ));

        // Форма добавления/редактирования и очистка секретов на закрытии
        ui.start_add("https://github.com/login");
        assert_eq!(ui.edit.url, "https://github.com");
        ui.edit.password = SecretString::from("TopSecret!99");
        ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com/login", Lang::Ru, (1280.0, 800.0));
        ui.snap_closed();
        assert!(ui.edit.password.is_empty());
        assert!(ui.unlock_pass.is_empty());
    }

    #[test]
    fn interactive_flows_setup_export_and_two_click_delete() {
        let mut store = PasswordStore::new();
        store.status = VaultStatus::NotCreated;
        store.win_hello = HelloAvailability::Available;
        let mut ui = PasswordsUi::new();
        ui.open(&store, false, Duration::from_secs(60), Some(1.0));

        // Когда доступен ПИН-код Windows, Enter запускает вход по Windows Hello без создания пароля
        assert!(!ui.accepts_text_input(&store));
        assert!(matches!(ui.handle_enter(&store, Lang::Ru), PmAction::CreateVaultWinHello));

        // При переключении на мастер-пароль (или без ПИН-кода) доступна обычная форма создания пароля
        ui.apply_hit(PmHit::ToggleSetupPasswordMode, &store, "", Lang::Ru);
        assert!(ui.accepts_text_input(&store));

        // Короткий пароль отклоняется
        ui.type_text("short");
        assert!(matches!(ui.handle_enter(&store, Lang::Ru), PmAction::None)); // перешёл на confirm
        ui.type_text("short");
        assert!(matches!(ui.handle_enter(&store, Lang::Ru), PmAction::SetError(_)));

        // Корректный мастер-пароль создаёт хранилище и затирает поля формы
        ui.setup_pass.clear();
        ui.setup_confirm.clear();
        ui.focus = InputTarget::SetupPass;
        ui.type_text("MyMaster!2026");
        ui.focus = InputTarget::SetupConfirm;
        ui.type_text("MyMaster!2026");
        match ui.handle_enter(&store, Lang::Ru) {
            PmAction::CreateVault(pw) => assert_eq!(pw.as_str(), "MyMaster!2026"),
            other => panic!("expected CreateVault, got {other:?}"),
        }
        assert!(ui.setup_pass.is_empty());
        assert!(ui.setup_confirm.is_empty());

        // Заблокированное хранилище Windows Hello: Enter запускает вход по ПИН-коду Windows
        store.status = VaultStatus::Locked;
        store.vault_auth = VaultAuth::WindowsHello;
        store.win_hello = HelloAvailability::Available;
        ui.open(&store, false, Duration::from_secs(60), Some(1.0));
        assert!(matches!(ui.handle_enter(&store, Lang::Ru), PmAction::UnlockVaultWinHello));

        // Разблокированный режим: экспорт с паролем и двухкликовое удаление
        let entry = VaultEntry {
            id: 42,
            title: "Example".into(),
            url: "https://example.com".into(),
            username: "u".into(),
            password: SecretString::from("Strong!Pass#99"),
            notes: String::new(),
            created_at: 1,
            updated_at: 1,
        };
        store.apply_unlocked(vec![entry], SecretKey::from_bytes([3u8; 32]), [4u8; 32], Argon2Params::DEFAULT);
        assert!(matches!(ui.apply_hit(PmHit::DeleteEntry(42), &store, "", Lang::Ru), PmAction::None));
        assert_eq!(ui.confirm_delete, Some(42));
        assert!(matches!(ui.apply_hit(PmHit::DeleteEntry(42), &store, "", Lang::Ru), PmAction::DeleteEntry(42)));

        ui.select_section(4);
        ui.focus = InputTarget::ExportPass;
        ui.type_text("ExportFile!2026");
        ui.focus = InputTarget::ExportConfirm;
        ui.type_text("ExportFile!2026");
        match ui.apply_hit(PmHit::ExportEncrypted, &store, "", Lang::Ru) {
            PmAction::StartExportEncrypted(pw) => assert_eq!(pw.as_str(), "ExportFile!2026"),
            other => panic!("expected StartExportEncrypted, got {other:?}"),
        }
    }

    #[test]
    fn windows_pin_screens_expose_clickable_controls_and_fit_both_languages() {
        let mut fs = gfx::make_font_system();
        let mut ui = PasswordsUi::new();
        let win = (1280.0, 800.0);

        let scan_hits = |ui: &PasswordsUi| -> Vec<PmHit> {
            let mut found = Vec::new();
            for y in (120..700).step_by(6) {
                for x in (450..1040).step_by(12) {
                    let h = ui.hit((x as f32, y as f32));
                    if h.clickable() && !found.contains(&h) {
                        found.push(h);
                    }
                }
            }
            found
        };

        for lang in Lang::ALL {
            // 1. Setup с ПИН-кодом Windows
            let mut store = PasswordStore::new();
            store.status = VaultStatus::NotCreated;
            store.win_hello = HelloAvailability::Available;
            ui.open(&store, false, Duration::from_secs(60), Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com", lang, win);
            let hits = scan_hits(&ui);
            assert!(hits.contains(&PmHit::SubmitSetupWinHello), "missing SubmitSetupWinHello ({lang:?})");
            assert!(hits.contains(&PmHit::ToggleSetupPasswordMode), "missing ToggleSetupPasswordMode ({lang:?})");

            // 2. Setup с переключением на мастер-пароль и возвратом на ПИН-код Windows
            ui.apply_hit(PmHit::ToggleSetupPasswordMode, &store, "", lang);
            ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com", lang, win);
            let hits = scan_hits(&ui);
            assert!(hits.contains(&PmHit::SubmitSetup), "missing SubmitSetup ({lang:?})");
            assert!(hits.contains(&PmHit::ToggleSetupPasswordMode), "missing back-to-PIN button ({lang:?})");

            // 3. Locked (WindowsHello + Available)
            store.status = VaultStatus::Locked;
            store.vault_auth = VaultAuth::WindowsHello;
            store.win_hello = HelloAvailability::Available;
            ui.open(&store, false, Duration::from_secs(60), Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com", lang, win);
            let hits = scan_hits(&ui);
            assert!(hits.contains(&PmHit::SubmitUnlockWinHello), "missing SubmitUnlockWinHello ({lang:?})");

            // 4. Locked (WindowsHello + Unavailable → восстановление)
            store.win_hello = HelloAvailability::Unavailable;
            ui.open(&store, false, Duration::from_secs(60), Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com", lang, win);
            let hits = scan_hits(&ui);
            assert!(hits.contains(&PmHit::SubmitRecoverToPassword), "missing SubmitRecoverToPassword ({lang:?})");
            assert!(hits.contains(&PmHit::RecheckWinHello), "missing RecheckWinHello ({lang:?})");

            // 5. Security (MasterPassword + Available → кнопка перехода на ПИН-код Windows)
            store.win_hello = HelloAvailability::Available;
            store.apply_unlocked(Vec::new(), SecretKey::from_bytes([1u8; 32]), [2u8; 32], Argon2Params::DEFAULT);
            ui.open(&store, false, Duration::from_secs(60), Some(1.0));
            ui.select_section(3);
            ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com", lang, win);
            let hits = scan_hits(&ui);
            assert!(hits.contains(&PmHit::SwitchToWinHello), "missing SwitchToWinHello ({lang:?})");
            assert!(hits.contains(&PmHit::ToggleChangeMaster), "missing ToggleChangeMaster ({lang:?})");

            // 6. Security (WindowsHello → кнопка задания мастер-пароля)
            store.apply_switched_to_win_hello(SecretKey::from_bytes([3u8; 32]), [4u8; 32], vec![5, 6]);
            ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com", lang, win);
            let hits = scan_hits(&ui);
            assert!(hits.contains(&PmHit::ToggleChangeMaster), "missing set master password button ({lang:?})");

            // Проверяем, что подписи экранов системной аутентификации умещаются в ширину карточки (514 px)
            let max_w = 820.0 - SIDE - 56.0 - 36.0;
            #[cfg(not(target_os = "macos"))]
            let samples = [
                (
                    lang.pick(
                        "На ПК настроен ПИН-код Windows — создавать отдельный пароль не нужно",
                        "Windows PIN is configured — no separate master password needed",
                    ),
                    12.0,
                ),
                (
                    lang.pick(
                        "Ключ хранилища (AES-256-GCM) защищён через Windows DPAPI и ПИН-код Windows Hello.",
                        "Vault key (AES-256-GCM) is protected via Windows DPAPI and your Windows Hello PIN.",
                    ),
                    11.5,
                ),
                (
                    lang.pick(
                        "Переключиться на мастер-пароль можно в любой момент в разделе «Безопасность».",
                        "You can switch to a master password anytime in the \"Security\" section.",
                    ),
                    11.5,
                ),
                (
                    lang.pick(
                        "Защита: ПИН-код Windows (Windows Hello) · DPAPI + AES-256-GCM · без истории Win+V",
                        "Protection: Windows PIN (Windows Hello) · DPAPI + AES-256-GCM · hidden from Win+V",
                    ),
                    11.5,
                ),
            ];
            #[cfg(target_os = "macos")]
            let samples = [
                (
                    lang.pick(
                        "На Mac настроены Touch ID / пароль — отдельный пароль не нужен",
                        "Touch ID / macOS password is ready — no separate password needed",
                    ),
                    12.0,
                ),
                (
                    lang.pick(
                        "Ключ хранилища (AES-256-GCM) защищён через Связку ключей macOS и Touch ID.",
                        "Vault key (AES-256-GCM) is protected via macOS Keychain and Touch ID.",
                    ),
                    11.5,
                ),
                (
                    lang.pick(
                        "Переключиться на мастер-пароль можно в любой момент в разделе «Безопасность».",
                        "You can switch to a master password anytime in the \"Security\" section.",
                    ),
                    11.5,
                ),
                (
                    lang.pick(
                        "Защита: Touch ID / пароль macOS · Keychain + AES-256-GCM · скрытый буфер",
                        "Protection: Touch ID / macOS password · Keychain + AES-256-GCM · concealed clipboard",
                    ),
                    11.5,
                ),
            ];
            for (txt, size) in samples {
                let lab = ui.p.label(&mut fs, txt, size, false);
                let w = ui.p.text_w(lab);
                assert!(w <= max_w, "label {txt:?} ({lang:?}) overflows card: {w:.1} > {max_w:.1}");
            }
        }
    }

    #[test]
    fn scrolled_entries_and_inputs_stay_clipped_within_list_viewport() {
        let mut fs = gfx::make_font_system();
        let mut ui = PasswordsUi::new();
        let mut store = PasswordStore::new();
        let entries: Vec<VaultEntry> = (0..16)
            .map(|i| VaultEntry {
                id: (i + 1) as u64,
                title: format!("account{i}.example.com"),
                url: format!("https://account{i}.example.com/login"),
                username: format!("user{i}@mail.ru"),
                password: SecretString::from(if i % 3 == 0 { "123456" } else { "Str0ng!Pass#2026" }),
                notes: String::new(),
                created_at: 100 + i as u64,
                updated_at: 100 + i as u64,
            })
            .collect();
        store.apply_unlocked(entries, SecretKey::from_bytes([5u8; 32]), [6u8; 32], Argon2Params::DEFAULT);
        ui.open(&store, false, Duration::from_secs(60), Some(1.0));

        let check_viewport_clips = |ui: &PasswordsUi, win: (f32, f32), scale: f32, ctx: &str| {
            let mw = (win.0 - 48.0).clamp(320.0, 820.0);
            let mh = (win.1 - 48.0).clamp(220.0, 540.0);
            let mx = (win.0 - mw) * 0.5;
            let my = (win.1 - mh) * 0.5;
            let side_right_px = ((mx + SIDE) * scale).round();
            let list_top_px = ((my + 58.0) * scale).round();
            let list_bot_px = ((my + mh - 10.0) * scale).round();
            let header_bot_px = ((my + 56.0) * scale).round();
            let header_texts = [
                "Все пароли",
                "Этот сайт",
                "Генератор",
                "Безопасность",
                "Импорт и экспорт",
                "Добавить",
                "+",
                "Назад",
                ICON_ADD,
                ICON_LOCK,
            ];

            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            assert!(!texts.is_empty(), "{ctx}: no texts rendered");
            for t in &texts {
                let in_right_pane = t.clip[0] >= side_right_px - 1.0;
                let is_header = t.clip[3] <= header_bot_px + 1.0
                    && header_texts.contains(&t.label.text());
                if in_right_pane && !is_header {
                    assert!(
                        t.clip[1] >= list_top_px - 1.0,
                        "{ctx}: text {:?} clip top {} < list_top {}",
                        t.label.text(),
                        t.clip[1],
                        list_top_px
                    );
                    assert!(
                        t.clip[3] <= list_bot_px + 1.0,
                        "{ctx}: text {:?} clip bottom {} > list_bot {}",
                        t.label.text(),
                        t.clip[3],
                        list_bot_px
                    );
                }
            }
        };

        // 1. Список паролей при разных прокрутках и DPI (включая 125%)
        let win = (1280.0, 800.0);
        for scale in [1.0f32, 1.25] {
            ui.select_section(0);
            ui.update(&mut fs, scale, 0.016, &store, "", Lang::Ru, win);
            assert!(ui.p.scroll_max > 200.0, "expected scrollable password list");
            for scroll in [0.0f32, 36.8, 60.0, 180.0, ui.p.scroll_max] {
                ui.p.scroll.snap(scroll);
                ui.update(&mut fs, scale, 0.016, &store, "", Lang::Ru, win);
                check_viewport_clips(&ui, win, scale, &format!("entries scale={scale} scroll={scroll}"));
            }
        }

        // 2. Раздел «Импорт и экспорт» с полями ввода при прокрутке
        ui.select_section(4);
        ui.export_pass = SecretString::from("ExportPass!123");
        ui.import_pass = SecretString::from("ImportPass!123");
        ui.update(&mut fs, 1.25, 0.016, &store, "", Lang::Ru, win);
        assert!(ui.p.scroll_max > 20.0);
        for scroll in [0.0f32, 48.0, 110.0, ui.p.scroll_max] {
            ui.p.scroll.snap(scroll);
            ui.update(&mut fs, 1.25, 0.016, &store, "", Lang::Ru, win);
            check_viewport_clips(&ui, win, 1.25, &format!("import_export scroll={scroll}"));
        }

        // 3. Раздел «Генератор» на компактном окне при прокрутке
        let short_win = (900.0, 360.0);
        ui.select_section(2);
        ui.update(&mut fs, 1.0, 0.016, &store, "", Lang::Ru, short_win);
        assert!(ui.p.scroll_max > 20.0);
        for scroll in [0.0f32, 40.0, 120.0, ui.p.scroll_max] {
            ui.p.scroll.snap(scroll);
            ui.update(&mut fs, 1.0, 0.016, &store, "", Lang::Ru, short_win);
            check_viewport_clips(&ui, short_win, 1.0, &format!("generator scroll={scroll}"));
        }

        // 4. Раздел «Безопасность» с проблемами при прокрутке
        ui.select_section(3);
        ui.update(&mut fs, 1.0, 0.016, &store, "", Lang::Ru, win);
        for scroll in [0.0f32, 60.0, ui.p.scroll_max] {
            ui.p.scroll.snap(scroll);
            ui.update(&mut fs, 1.0, 0.016, &store, "", Lang::Ru, win);
            check_viewport_clips(&ui, win, 1.0, &format!("security scroll={scroll}"));
        }
    }
}
