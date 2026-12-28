//! Экспресс-панель главной страницы (Speed Dial): закреплённые вкладки, папки и защита PIN-кодом.
//!
//! Хранение: `%LOCALAPPDATA%\Violet\speed_dial.json`.
//! PIN-коды никогда не сохраняются в открытом виде: на каждый защищённый элемент генерируется
//! 16-байтная случайная соль (`BCryptGenRandom`) и вычисляется хэш Argon2id (RFC 9106),
//! а проверка выполняется за постоянное время (`crypto::ct_eq`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::crypto::{self, Argon2Params};
use crate::i18n::{self, Lang};
use crate::passwords::json_quote;
use crate::settings::{HOME_PIN_BLUR_MAX, Settings};
use crate::theme;

const HOME_HTML_TEMPLATE: &str = include_str!("home.html");

/// Классический акцент плитки и папки (фирменный фиолетовый Violet).
pub const TILE_COLOR_CLASSIC: u32 = theme::ACCENT_RGB;
/// Серый (графитовый) акцент плитки и папки.
pub const TILE_COLOR_GRAY: u32 = 0x9B95AB;

/// Режим цвета акцента закреплённой вкладки или папки на главной странице.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TileAccent {
    /// Следует глобальной настройке `home_auto_accent` (по умолчанию вкл → авто, выкл → классический).
    #[default]
    Default,
    /// Без цвета акцента («Нет» / «Никакой»).
    None,
    /// Серый (графитовый `#9B95AB`).
    Gray,
    /// Классический фиолетовый Violet (`#9F8FE0`).
    Classic,
    /// Явно выбранный автоподбор цвета по иконке сайта (или содержимому папки).
    Auto,
}

impl TileAccent {
    pub const fn key(self) -> &'static str {
        match self {
            TileAccent::Default => "default",
            TileAccent::None => "none",
            TileAccent::Gray => "gray",
            TileAccent::Classic => "classic",
            TileAccent::Auto => "auto",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "default" => Some(TileAccent::Default),
            "none" => Some(TileAccent::None),
            "gray" | "grey" => Some(TileAccent::Gray),
            "classic" => Some(TileAccent::Classic),
            "auto" => Some(TileAccent::Auto),
            _ => None,
        }
    }

    /// Фактический режим отображения среди 4 вариантов меню (`none`, `gray`, `classic`, `auto`).
    pub const fn effective_key(self, auto_enabled: bool) -> &'static str {
        match self {
            TileAccent::None => "none",
            TileAccent::Gray => "gray",
            TileAccent::Classic => "classic",
            TileAccent::Auto => "auto",
            TileAccent::Default => {
                if auto_enabled {
                    "auto"
                } else {
                    "classic"
                }
            }
        }
    }

    /// Итоговый цвет (`None` — без акцента, `Some(0xRRGGBB)` — конкретный оттенок).
    pub const fn resolve_color(self, auto_rgb: u32, auto_enabled: bool) -> Option<u32> {
        match self {
            TileAccent::None => None,
            TileAccent::Gray => Some(TILE_COLOR_GRAY),
            TileAccent::Classic => Some(TILE_COLOR_CLASSIC),
            TileAccent::Auto => Some(auto_rgb),
            TileAccent::Default => Some(if auto_enabled { auto_rgb } else { TILE_COLOR_CLASSIC }),
        }
    }
}

/// Параметры Argon2id для PIN-кодов плиток и папок: 8 МиБ RAM, 2 прохода (~10–15 мс в релизе).
const PIN_ARGON2: Argon2Params = Argon2Params { m_cost: 8192, t_cost: 2, p_cost: 1 };

pub const PIN_MIN_LEN: usize = 1;
pub const PIN_MAX_LEN: usize = 32;
pub const MAX_TITLE_LEN: usize = 80;
pub const MAX_URL_LEN: usize = 2048;
const MAX_FAVICON_BYTES: usize = 256 * 1024;
const FAVICON_TIMEOUT_MS: i32 = 6_000;

/// Переводит процент уровня блюра (0–100 %) в радиус CSS `filter: blur(Xpx)` (0..24 px).
pub fn pin_blur_px(percent: u32) -> f32 {
    let pct = percent.min(HOME_PIN_BLUR_MAX) as f32;
    (pct * 0.24 * 10.0).round() / 10.0
}

/// Криптографический хэш PIN-кода (случайная 16-байтная соль + 32-байтный Argon2id + длина для автовхода).
#[derive(Clone, PartialEq, Eq)]
pub struct PinHash {
    pub salt: [u8; 16],
    pub hash: [u8; 32],
    pub len: u8,
}

impl std::fmt::Debug for PinHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PinHash([REDACTED])")
    }
}

impl PinHash {
    pub fn create(pin: &str) -> Result<Self, String> {
        let clean = validate_pin(pin)?;
        let len = clean.chars().count().min(PIN_MAX_LEN) as u8;
        let salt = crypto::random_array::<16>()?;
        let key = crypto::derive_master_key(clean.as_bytes(), &salt, PIN_ARGON2)?;
        Ok(Self { salt, hash: *key.as_bytes(), len })
    }

    pub fn verify(&self, pin: &str) -> bool {
        let Ok(clean) = validate_pin(pin) else {
            return false;
        };
        let Ok(key) = crypto::derive_master_key(clean.as_bytes(), &self.salt, PIN_ARGON2) else {
            return false;
        };
        crypto::ct_eq(key.as_bytes(), &self.hash)
    }

    fn from_hex(salt_hex: &str, hash_hex: &str, len: u8) -> Option<Self> {
        let salt_vec = decode_hex(salt_hex)?;
        let hash_vec = decode_hex(hash_hex)?;
        if salt_vec.len() != 16 || hash_vec.len() != 32 {
            return None;
        }
        let mut salt = [0u8; 16];
        let mut hash = [0u8; 32];
        salt.copy_from_slice(&salt_vec);
        hash.copy_from_slice(&hash_vec);
        Some(Self { salt, hash, len })
    }
}

pub fn validate_pin(pin: &str) -> Result<&str, String> {
    let s = pin.trim();
    let len = s.chars().count();
    if len < PIN_MIN_LEN {
        return Err("Введите PIN-код".into());
    }
    if len > PIN_MAX_LEN {
        return Err("PIN-код слишком длинный".into());
    }
    if s.chars().any(|c| c.is_control()) {
        return Err("PIN-код содержит недопустимые символы".into());
    }
    Ok(s)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PinAction {
    Keep,
    Set(String),
    Clear,
}

#[derive(Clone, Debug)]
pub struct DialTile {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub accent: TileAccent,
    pub pin: Option<PinHash>,
}

#[derive(Clone, Debug)]
pub struct DialFolder {
    pub id: u64,
    pub title: String,
    pub accent: TileAccent,
    pub pin: Option<PinHash>,
    pub children: Vec<DialTile>,
}

#[derive(Clone, Debug)]
pub enum DialItem {
    Tile(DialTile),
    Folder(DialFolder),
}

/// Разблокированные в рамках конкретной домашней вкладки элементы с PIN-кодом.
#[derive(Clone, Default, Debug)]
pub struct HomeUnlocked {
    pub tiles: HashSet<u64>,
    pub folders: HashSet<u64>,
}

impl HomeUnlocked {
    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty() && self.folders.is_empty()
    }

    pub fn is_tile_unlocked(&self, id: u64) -> bool {
        self.tiles.contains(&id)
    }

    pub fn is_folder_unlocked(&self, id: u64) -> bool {
        self.folders.contains(&id)
    }
}

/// Подсказка об открытой вкладке браузера (для быстрого закрепления в 1 клик).
#[derive(Clone, Debug)]
pub struct OpenTabHint {
    pub title: String,
    pub url: String,
    pub host: String,
}

pub struct SpeedDialStore {
    pub items: Vec<DialItem>,
    next_id: u64,
    path: Option<PathBuf>,
}

fn default_path() -> Option<PathBuf> {
    std::env::var("LOCALAPPDATA")
        .ok()
        .map(|p| PathBuf::from(p).join("Violet").join("speed_dial.json"))
}

/// Состояние закрепления URL на главной странице.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PinStatus {
    /// Страница ещё не закреплена на главной.
    #[default]
    NotPinned,
    /// Страница закреплена и не защищена PIN-кодом (можно открепить через ПКМ).
    PinnedUnlocked,
    /// Страница закреплена под PIN-кодом (защищена от случайного открепления без ввода PIN).
    PinnedLocked,
}

impl SpeedDialStore {
    pub fn empty() -> Self {
        Self { items: Vec::new(), next_id: 1, path: None }
    }

    pub fn load() -> Self {
        let path = default_path();
        let Some(p) = path.as_deref() else {
            return Self::empty();
        };
        let mut store = Self::load_from_path(p);
        store.path = path;
        store
    }

    pub fn load_from_path(path: &Path) -> Self {
        let mut store = match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).unwrap_or_else(|_| Self::empty()),
            Err(_) => Self::empty(),
        };
        store.path = Some(path.to_path_buf());
        store
    }

    pub fn save(&self) {
        let Some(p) = &self.path else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let data = self.serialize();
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, &data).is_ok() {
            if std::fs::rename(&tmp, p).is_err() {
                let _ = std::fs::write(p, &data);
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::write(p, &data);
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }

    pub fn find_tile(&self, tile_id: u64, folder_id: Option<u64>) -> Option<&DialTile> {
        match folder_id {
            None => self.items.iter().find_map(|it| match it {
                DialItem::Tile(t) if t.id == tile_id => Some(t),
                _ => None,
            }),
            Some(fid) => self.find_folder(fid)?.children.iter().find(|t| t.id == tile_id),
        }
    }

    pub fn find_folder(&self, folder_id: u64) -> Option<&DialFolder> {
        self.items.iter().find_map(|it| match it {
            DialItem::Folder(f) if f.id == folder_id => Some(f),
            _ => None,
        })
    }

    /// Проверяет статус закрепления указанного URL на главной странице (в корне и во всех папках).
    pub fn pin_status(&self, raw_url: &str) -> PinStatus {
        let Some(target) = canonical_url_key(raw_url) else {
            return PinStatus::NotPinned;
        };
        let matches = |tile: &DialTile| canonical_url_key(&tile.url).as_deref() == Some(target.as_str());
        let mut found_locked = false;
        for it in &self.items {
            match it {
                DialItem::Tile(t) if matches(t) => {
                    if t.pin.is_none() {
                        return PinStatus::PinnedUnlocked;
                    }
                    found_locked = true;
                }
                DialItem::Folder(f) => {
                    for t in &f.children {
                        if matches(t) {
                            if f.pin.is_none() && t.pin.is_none() {
                                return PinStatus::PinnedUnlocked;
                            }
                            found_locked = true;
                        }
                    }
                }
                _ => {}
            }
        }
        if found_locked {
            PinStatus::PinnedLocked
        } else {
            PinStatus::NotPinned
        }
    }

    /// Проверяет, закреплён ли уже указанный URL на главной странице (в корне или внутри любой папки).
    #[cfg(test)]
    pub fn contains_url(&self, raw_url: &str) -> bool {
        self.pin_status(raw_url) != PinStatus::NotPinned
    }

    /// Переключает закрепление страницы на главной через ПКМ:
    /// - если не закреплена → добавляет плитку в корень и возвращает `Ok(Some(tile_id))`;
    /// - если закреплена и не защищена PIN → удаляет все совпавшие незаблокированные плитки и возвращает `Ok(None)`;
    /// - если закреплена под PIN → ничего не меняет и возвращает `Ok(None)`.
    pub fn toggle_pin_by_url(&mut self, title: &str, raw_url: &str) -> Result<Option<u64>, String> {
        match self.pin_status(raw_url) {
            PinStatus::NotPinned => self.add_tile(title, raw_url, None, None, None).map(Some),
            PinStatus::PinnedLocked => Ok(None),
            PinStatus::PinnedUnlocked => {
                let Some(target) = canonical_url_key(raw_url) else {
                    return Ok(None);
                };
                let is_match = |t: &DialTile| canonical_url_key(&t.url).as_deref() == Some(target.as_str());
                let mut removed = false;
                self.items.retain_mut(|it| match it {
                    DialItem::Tile(t) if t.pin.is_none() && is_match(t) => {
                        removed = true;
                        false
                    }
                    DialItem::Folder(f) if f.pin.is_none() => {
                        let before = f.children.len();
                        f.children.retain(|t| !(t.pin.is_none() && is_match(t)));
                        if f.children.len() != before {
                            removed = true;
                        }
                        true
                    }
                    _ => true,
                });
                if removed {
                    self.save();
                }
                Ok(None)
            }
        }
    }

    fn find_folder_mut(&mut self, folder_id: u64) -> Option<&mut DialFolder> {
        self.items.iter_mut().find_map(|it| match it {
            DialItem::Folder(f) if f.id == folder_id => Some(f),
            _ => None,
        })
    }

    pub fn add_tile(
        &mut self,
        title: &str,
        raw_url: &str,
        accent: Option<TileAccent>,
        folder_id: Option<u64>,
        pin: Option<&str>,
    ) -> Result<u64, String> {
        let url = normalize_url(raw_url)?;
        let title = clean_title(title, &default_title_for_url(&url));
        let accent = accent.unwrap_or(TileAccent::Default);
        let pin_hash = match pin.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => Some(PinHash::create(p)?),
            None => None,
        };
        if let Some(fid) = folder_id
            && self.find_folder(fid).is_none()
        {
            return Err("Папка не найдена".into());
        }
        let id = self.alloc_id();
        let tile = DialTile { id, title, url, accent, pin: pin_hash };
        if let Some(fid) = folder_id {
            self.find_folder_mut(fid).unwrap().children.push(tile);
        } else {
            self.items.push(DialItem::Tile(tile));
        }
        self.save();
        Ok(id)
    }

    pub fn add_folder(
        &mut self,
        title: &str,
        accent: Option<TileAccent>,
        pin: Option<&str>,
    ) -> Result<u64, String> {
        let trimmed = clean_single_line(title, MAX_TITLE_LEN);
        if trimmed.is_empty() {
            return Err("Введите название папки".into());
        }
        let accent = accent.unwrap_or(TileAccent::Default);
        let pin_hash = match pin.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => Some(PinHash::create(p)?),
            None => None,
        };
        let id = self.alloc_id();
        self.items.push(DialItem::Folder(DialFolder {
            id,
            title: trimmed,
            accent,
            pin: pin_hash,
            children: Vec::new(),
        }));
        self.save();
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_tile(
        &mut self,
        tile_id: u64,
        from_folder_id: Option<u64>,
        target_folder_id: Option<u64>,
        title: &str,
        raw_url: &str,
        accent: TileAccent,
        pin_action: PinAction,
    ) -> Result<(), String> {
        let url = normalize_url(raw_url)?;
        let title = clean_title(title, &default_title_for_url(&url));
        let new_pin = match pin_action {
            PinAction::Keep => None,
            PinAction::Set(p) => Some(Some(PinHash::create(&p)?)),
            PinAction::Clear => Some(None),
        };
        if let Some(tfid) = target_folder_id
            && self.find_folder(tfid).is_none()
        {
            return Err("Целевая папка не найдена".into());
        }

        if from_folder_id == target_folder_id {
            let tile = match from_folder_id {
                None => self.items.iter_mut().find_map(|it| match it {
                    DialItem::Tile(t) if t.id == tile_id => Some(t),
                    _ => None,
                }),
                Some(fid) => self
                    .find_folder_mut(fid)
                    .and_then(|f| f.children.iter_mut().find(|t| t.id == tile_id)),
            }
            .ok_or_else(|| "Плитка не найдена".to_string())?;
            tile.title = title;
            tile.url = url;
            tile.accent = accent;
            if let Some(p) = new_pin {
                tile.pin = p;
            }
        } else {
            let mut tile = self
                .take_tile(tile_id, from_folder_id)
                .ok_or_else(|| "Плитка не найдена".to_string())?;
            tile.title = title;
            tile.url = url;
            tile.accent = accent;
            if let Some(p) = new_pin {
                tile.pin = p;
            }
            match target_folder_id {
                None => self.items.push(DialItem::Tile(tile)),
                Some(tfid) => self.find_folder_mut(tfid).unwrap().children.push(tile),
            }
        }
        self.save();
        Ok(())
    }

    pub fn update_folder(
        &mut self,
        folder_id: u64,
        title: &str,
        accent: TileAccent,
        pin_action: PinAction,
    ) -> Result<(), String> {
        let trimmed = clean_single_line(title, MAX_TITLE_LEN);
        if trimmed.is_empty() {
            return Err("Введите название папки".into());
        }
        let new_pin = match pin_action {
            PinAction::Keep => None,
            PinAction::Set(p) => Some(Some(PinHash::create(&p)?)),
            PinAction::Clear => Some(None),
        };
        let folder = self.find_folder_mut(folder_id).ok_or_else(|| "Папка не найдена".to_string())?;
        folder.title = trimmed;
        folder.accent = accent;
        if let Some(p) = new_pin {
            folder.pin = p;
        }
        self.save();
        Ok(())
    }

    pub fn delete_tile(&mut self, tile_id: u64, folder_id: Option<u64>) -> bool {
        let removed = self.take_tile(tile_id, folder_id).is_some();
        if removed {
            self.save();
        }
        removed
    }

    pub fn delete_folder(&mut self, folder_id: u64, keep_children: bool) -> bool {
        let Some(pos) = self.items.iter().position(|it| matches!(it, DialItem::Folder(f) if f.id == folder_id))
        else {
            return false;
        };
        let DialItem::Folder(folder) = self.items.remove(pos) else {
            return false;
        };
        if keep_children && !folder.children.is_empty() {
            let mut idx = pos;
            for child in folder.children {
                self.items.insert(idx, DialItem::Tile(child));
                idx += 1;
            }
        }
        self.save();
        true
    }

    /// Перемещает плитку или папку: переупорядочивание на верхнем уровне, внутри папки,
    /// перенос плитки в папку или вынос плитки из папки на главный экран.
    pub fn move_item(
        &mut self,
        is_folder: bool,
        id: u64,
        from_folder_id: Option<u64>,
        to_folder_id: Option<u64>,
        to_index: Option<usize>,
    ) -> bool {
        if is_folder {
            // Папки живут только на верхнем уровне
            if from_folder_id.is_some() || to_folder_id.is_some() {
                return false;
            }
            let Some(pos) = self.items.iter().position(|it| matches!(it, DialItem::Folder(f) if f.id == id)) else {
                return false;
            };
            let item = self.items.remove(pos);
            let idx = to_index.unwrap_or(self.items.len()).min(self.items.len());
            self.items.insert(idx, item);
            self.save();
            return true;
        }

        if let Some(tfid) = to_folder_id
            && self.find_folder(tfid).is_none()
        {
            return false;
        }
        let Some(tile) = self.take_tile(id, from_folder_id) else {
            return false;
        };
        match to_folder_id {
            None => {
                let idx = to_index.unwrap_or(self.items.len()).min(self.items.len());
                self.items.insert(idx, DialItem::Tile(tile));
            }
            Some(tfid) => {
                let f = self.find_folder_mut(tfid).unwrap();
                let idx = to_index.unwrap_or(f.children.len()).min(f.children.len());
                f.children.insert(idx, tile);
            }
        }
        self.save();
        true
    }

    fn take_tile(&mut self, tile_id: u64, folder_id: Option<u64>) -> Option<DialTile> {
        match folder_id {
            None => {
                let pos = self
                    .items
                    .iter()
                    .position(|it| matches!(it, DialItem::Tile(t) if t.id == tile_id))?;
                match self.items.remove(pos) {
                    DialItem::Tile(t) => Some(t),
                    DialItem::Folder(_) => None,
                }
            }
            Some(fid) => {
                let f = self.find_folder_mut(fid)?;
                let pos = f.children.iter().position(|t| t.id == tile_id)?;
                Some(f.children.remove(pos))
            }
        }
    }

    pub fn verify_tile_pin(&mut self, tile_id: u64, folder_id: Option<u64>, pin: &str) -> bool {
        let mut need_save = false;
        let ok = {
            let tile = match folder_id {
                None => self.items.iter_mut().find_map(|it| match it {
                    DialItem::Tile(t) if t.id == tile_id => Some(t),
                    _ => None,
                }),
                Some(fid) => self
                    .find_folder_mut(fid)
                    .and_then(|f| f.children.iter_mut().find(|t| t.id == tile_id)),
            };
            let Some(tile) = tile else {
                return false;
            };
            match &mut tile.pin {
                Some(h) => {
                    let matched = h.verify(pin);
                    if matched
                        && h.len == 0
                        && let Ok(clean) = validate_pin(pin)
                    {
                        h.len = clean.chars().count().min(PIN_MAX_LEN) as u8;
                        need_save = true;
                    }
                    matched
                }
                None => true,
            }
        };
        if need_save {
            self.save();
        }
        ok
    }

    pub fn verify_folder_pin(&mut self, folder_id: u64, pin: &str) -> bool {
        let mut need_save = false;
        let ok = {
            let Some(folder) = self.find_folder_mut(folder_id) else {
                return false;
            };
            match &mut folder.pin {
                Some(h) => {
                    let matched = h.verify(pin);
                    if matched
                        && h.len == 0
                        && let Ok(clean) = validate_pin(pin)
                    {
                        h.len = clean.chars().count().min(PIN_MAX_LEN) as u8;
                        need_save = true;
                    }
                    matched
                }
                None => true,
            }
        };
        if need_save {
            self.save();
        }
        ok
    }

    /// Уникальные домены всех закреплённых сайтов (верхнего уровня и внутри папок).
    pub fn unique_hosts(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut push = |url: &str| {
            let h = extract_host_label(url);
            if !h.is_empty() && !out.contains(&h) {
                out.push(h);
            }
        };
        for item in &self.items {
            match item {
                DialItem::Tile(t) => push(&t.url),
                DialItem::Folder(f) => {
                    for c in &f.children {
                        push(&c.url);
                    }
                }
            }
        }
        out
    }

    /// Сериализация на диск (в `%LOCALAPPDATA%\Violet\speed_dial.json`).
    pub fn serialize(&self) -> String {
        let mut s = String::with_capacity(128 + self.items.len() * 192);
        s.push_str("{\"version\":1,\"next_id\":");
        s.push_str(&self.next_id.to_string());
        s.push_str(",\"items\":[");
        for (i, item) in self.items.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            match item {
                DialItem::Tile(t) => write_tile_disk_json(&mut s, t),
                DialItem::Folder(f) => {
                    s.push_str("{\"kind\":\"folder\",\"id\":");
                    s.push_str(&f.id.to_string());
                    s.push_str(",\"title\":");
                    s.push_str(&json_quote(&f.title));
                    s.push_str(",\"accent\":");
                    s.push_str(&json_quote(f.accent.key()));
                    if let Some(pin) = &f.pin {
                        write_pin_disk_json(&mut s, pin);
                    }
                    s.push_str(",\"children\":[");
                    for (ci, child) in f.children.iter().enumerate() {
                        if ci > 0 {
                            s.push(',');
                        }
                        write_tile_disk_json(&mut s, child);
                    }
                    s.push_str("]}");
                }
            }
        }
        s.push_str("]}");
        s
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let root = JsonVal::parse(text)?;
        let obj = root.as_obj().ok_or_else(|| "Некорректная структура speed_dial.json".to_string())?;
        let arr = obj
            .get("items")
            .and_then(JsonVal::as_arr)
            .ok_or_else(|| "Отсутствует список items".to_string())?;
        let mut max_id = 0u64;
        let mut items = Vec::with_capacity(arr.len());
        for raw in arr {
            let Some(m) = raw.as_obj() else { continue };
            let kind = m.get("kind").and_then(JsonVal::as_str).unwrap_or("tile");
            if kind == "folder" {
                let id = m.get("id").and_then(JsonVal::as_u64).unwrap_or_else(|| max_id + 1);
                max_id = max_id.max(id);
                let title = clean_single_line(m.get("title").and_then(JsonVal::as_str).unwrap_or(""), MAX_TITLE_LEN);
                if title.is_empty() {
                    continue;
                }
                let accent = parse_accent_disk_json(m);
                let pin = parse_pin_disk_json(m.get("pin"));
                let mut children = Vec::new();
                if let Some(ch_arr) = m.get("children").and_then(JsonVal::as_arr) {
                    for c_raw in ch_arr {
                        if let Some(t) = parse_tile_disk_json(c_raw, &mut max_id) {
                            children.push(t);
                        }
                    }
                }
                items.push(DialItem::Folder(DialFolder { id, title, accent, pin, children }));
            } else if let Some(t) = parse_tile_disk_json(raw, &mut max_id) {
                items.push(DialItem::Tile(t));
            }
        }
        let saved_next = obj.get("next_id").and_then(JsonVal::as_u64).unwrap_or(1);
        let next_id = saved_next.max(max_id + 1).max(1);
        Ok(Self { items, next_id, path: None })
    }
}

fn write_pin_disk_json(s: &mut String, pin: &PinHash) {
    s.push_str(",\"pin\":{\"salt\":\"");
    s.push_str(&encode_hex(&pin.salt));
    s.push_str("\",\"hash\":\"");
    s.push_str(&encode_hex(&pin.hash));
    s.push_str("\",\"len\":");
    s.push_str(&pin.len.to_string());
    s.push('}');
}

fn write_tile_disk_json(s: &mut String, t: &DialTile) {
    s.push_str("{\"kind\":\"tile\",\"id\":");
    s.push_str(&t.id.to_string());
    s.push_str(",\"title\":");
    s.push_str(&json_quote(&t.title));
    s.push_str(",\"url\":");
    s.push_str(&json_quote(&t.url));
    s.push_str(",\"accent\":");
    s.push_str(&json_quote(t.accent.key()));
    if let Some(pin) = &t.pin {
        write_pin_disk_json(s, pin);
    }
    s.push('}');
}

fn parse_accent_disk_json(m: &HashMap<String, JsonVal>) -> TileAccent {
    if let Some(a) = m.get("accent").and_then(JsonVal::as_str).and_then(TileAccent::from_key) {
        return a;
    }
    if let Some(a) = m.get("color").and_then(JsonVal::as_str).and_then(TileAccent::from_key) {
        return a;
    }
    // Старые записи с произвольным hex из прежней палитры мигрируют на автоматический подбор
    TileAccent::Default
}

fn parse_pin_disk_json(val: Option<&JsonVal>) -> Option<PinHash> {
    let m = val?.as_obj()?;
    let salt = m.get("salt")?.as_str()?;
    let hash = m.get("hash")?.as_str()?;
    let len = m.get("len").and_then(JsonVal::as_u64).unwrap_or(0).min(PIN_MAX_LEN as u64) as u8;
    PinHash::from_hex(salt, hash, len)
}

fn parse_tile_disk_json(raw: &JsonVal, max_id: &mut u64) -> Option<DialTile> {
    let m = raw.as_obj()?;
    let raw_url = m.get("url").and_then(JsonVal::as_str)?;
    let url = normalize_url(raw_url).ok()?;
    let id = m.get("id").and_then(JsonVal::as_u64).unwrap_or_else(|| *max_id + 1);
    *max_id = (*max_id).max(id);
    let title = clean_title(m.get("title").and_then(JsonVal::as_str).unwrap_or(""), &default_title_for_url(&url));
    let accent = parse_accent_disk_json(m);
    let pin = parse_pin_disk_json(m.get("pin"));
    Some(DialTile { id, title, url, accent, pin })
}

// ─────────── Кэш иконок сайтов на диске (%LOCALAPPDATA%\Violet\favicons) ───────────

/// Локальный кэш фавиконок (data-URI) и их автоподобранных цветов акцента.
/// При старте браузера загружается с диска, а затем 1 раз обновляется в фоне для всех доменов.
#[derive(Default)]
pub struct FaviconCache {
    map: HashMap<String, String>,
    colors: HashMap<String, u32>,
    dir: Option<PathBuf>,
}

fn default_favicon_dir() -> Option<PathBuf> {
    std::env::var("LOCALAPPDATA")
        .ok()
        .map(|p| PathBuf::from(p).join("Violet").join("favicons"))
}

fn favicon_filename(host: &str) -> String {
    let h = crypto::blake2b_256(host.as_bytes());
    format!("{}.uri", encode_hex(&h[..12]))
}

impl FaviconCache {
    pub fn empty() -> Self {
        Self { map: HashMap::new(), colors: HashMap::new(), dir: None }
    }

    pub fn load_for_hosts(hosts: &[String]) -> Self {
        let dir = default_favicon_dir();
        let Some(d) = dir.as_deref() else {
            return Self::empty();
        };
        Self::load_from_dir(d, hosts)
    }

    pub fn load_from_dir(dir: &Path, hosts: &[String]) -> Self {
        let mut map = HashMap::new();
        let mut colors = HashMap::new();
        for host in hosts {
            let key = host.to_ascii_lowercase();
            let path = dir.join(favicon_filename(&key));
            if let Ok(uri) = std::fs::read_to_string(&path) {
                let uri = uri.trim();
                if uri.starts_with("data:image/") && uri.len() <= MAX_FAVICON_BYTES * 2 {
                    if let Some(c) = extract_accent_from_data_uri(uri) {
                        colors.insert(key.clone(), c);
                    }
                    map.insert(key, uri.to_string());
                }
            }
        }
        Self { map, colors, dir: Some(dir.to_path_buf()) }
    }

    pub fn get(&self, host: &str) -> Option<&str> {
        let key = host.to_ascii_lowercase();
        self.map.get(&key).map(String::as_str)
    }

    pub fn accent_color(&self, host: &str) -> Option<u32> {
        let key = host.to_ascii_lowercase();
        self.colors.get(&key).copied()
    }

    pub fn contains(&self, host: &str) -> bool {
        self.map.contains_key(&host.to_ascii_lowercase())
    }

    /// Сохраняет иконку в память и на диск, одновременно пересчитывая её доминирующий акцент.
    /// Возвращает `true`, если иконка новая или обновилась.
    pub fn set_and_save(&mut self, host: &str, data_uri: String) -> bool {
        let key = host.to_ascii_lowercase();
        if self.map.get(&key).is_some_and(|old| old == &data_uri) {
            if !self.colors.contains_key(&key)
                && let Some(c) = extract_accent_from_data_uri(&data_uri)
            {
                self.colors.insert(key, c);
            }
            return false;
        }
        if let Some(dir) = &self.dir {
            let _ = std::fs::create_dir_all(dir);
            let p = dir.join(favicon_filename(&key));
            let tmp = p.with_extension("uri.tmp");
            if std::fs::write(&tmp, &data_uri).is_ok() {
                if std::fs::rename(&tmp, &p).is_err() {
                    let _ = std::fs::write(&p, &data_uri);
                    let _ = std::fs::remove_file(&tmp);
                }
            } else {
                let _ = std::fs::write(&p, &data_uri);
            }
        }
        match extract_accent_from_data_uri(&data_uri) {
            Some(c) => {
                self.colors.insert(key.clone(), c);
            }
            None => {
                self.colors.remove(&key);
            }
        }
        self.map.insert(key, data_uri);
        true
    }
}

/// Извлекает гармоничный акцентный цвет (`0xRRGGBB`) из `data:image/...;base64,...` фавиконки.
/// Возвращает `TILE_COLOR_GRAY` для монохромных иконок (чёрно-белые/серые) и `None`,
/// если изображение не удалось декодировать.
pub fn extract_accent_from_data_uri(uri: &str) -> Option<u32> {
    let rest = uri.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    let mime = meta.split(';').next()?.trim().to_ascii_lowercase();
    if !meta.to_ascii_lowercase().contains(";base64") {
        return None;
    }
    let bytes = crate::ext_store::base64_decode(payload)?;
    if mime == "image/svg+xml" {
        let text = std::str::from_utf8(&bytes).ok()?;
        return extract_accent_from_svg(text);
    }
    let frame = crate::capture::decode_image_bgra(&bytes)?;
    extract_accent_from_bgra(&frame.pixels)
}

/// Выбирает доминирующий фирменный оттенок из пикселей BGRA8 через 36-секторное
/// голосование по цветовому тону (Hue) с гармонизацией под тёмную тему Violet.
pub fn extract_accent_from_bgra(pixels: &[u8]) -> Option<u32> {
    let px_count = pixels.len() / 4;
    if px_count == 0 {
        return None;
    }
    // Для крупных иконок прореживаем выборку до ~4096 пикселей для мгновенного анализа
    let step = (px_count / 4096).max(1);

    let mut bin_w = [0.0f32; 36];
    let mut bin_cos = [0.0f32; 36];
    let mut bin_sin = [0.0f32; 36];
    let mut bin_s = [0.0f32; 36];
    let mut bin_v = [0.0f32; 36];
    let mut opaque_count = 0u32;
    let mut chromatic_count = 0u32;

    let mut i = 0usize;
    while i < px_count {
        let off = i * 4;
        let b = pixels[off];
        let g = pixels[off + 1];
        let r = pixels[off + 2];
        let a = pixels[off + 3];
        i += step;

        if a < 96 {
            continue;
        }
        opaque_count += 1;

        let rgb = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
        let (h, s, v) = theme::rgb_to_hsv(rgb);
        // Отсекаем ахроматические (белый, чёрный, серый) и почти белые фоновые пиксели
        if s < 0.16 || v < 0.12 || (v > 0.94 && s < 0.20) {
            continue;
        }

        chromatic_count += 1;
        let alpha_w = a as f32 / 255.0;
        let v_w = (v.min(0.85) / 0.85).powf(0.65) * (0.35 + 0.65 * (1.0 - (v - 0.68).abs().min(0.68)));
        let w = alpha_w * s.powf(1.5) * v_w;
        if w <= 1e-6 {
            continue;
        }

        let idx = ((h / 10.0).floor() as usize) % 36;
        let rad = h.to_radians();
        bin_w[idx] += w;
        bin_cos[idx] += w * rad.cos();
        bin_sin[idx] += w * rad.sin();
        bin_s[idx] += w * s;
        bin_v[idx] += w * v;
    }

    if opaque_count == 0 {
        return None;
    }
    // Монохромные иконки (GitHub, X, Notion, Apple и т.п.) получают чистый серый акцент
    if chromatic_count == 0 || (chromatic_count as f32 / opaque_count as f32) < 0.035 {
        return Some(TILE_COLOR_GRAY);
    }

    let mut best_bin = 0usize;
    let mut best_score = -1.0f32;
    for idx in 0..36 {
        let prev = (idx + 35) % 36;
        let next = (idx + 1) % 36;
        let score = bin_w[prev] * 0.45 + bin_w[idx] + bin_w[next] * 0.45;
        if score > best_score {
            best_score = score;
            best_bin = idx;
        }
    }
    if best_score <= 1e-4 {
        return Some(TILE_COLOR_GRAY);
    }

    let prev = (best_bin + 35) % 36;
    let next = (best_bin + 1) % 36;
    let mut sum_w = 0.0f32;
    let mut sum_cos = 0.0f32;
    let mut sum_sin = 0.0f32;
    let mut sum_s = 0.0f32;
    let mut sum_v = 0.0f32;
    for (idx, k) in [(prev, 0.6f32), (best_bin, 1.0f32), (next, 0.6f32)] {
        sum_w += bin_w[idx] * k;
        sum_cos += bin_cos[idx] * k;
        sum_sin += bin_sin[idx] * k;
        sum_s += bin_s[idx] * k;
        sum_v += bin_v[idx] * k;
    }
    if sum_w <= 1e-5 {
        return Some(TILE_COLOR_GRAY);
    }

    let hue = sum_sin.atan2(sum_cos).to_degrees().rem_euclid(360.0);
    let sat = sum_s / sum_w;
    let val = sum_v / sum_w;
    Some(harmonize_accent_hsv(hue, sat, val))
}

/// Подгоняет насыщенность и яркость извлечённого оттенка так, чтобы он читался
/// мягко и выразительно на тёмных карточках Violet (`#221F29`).
fn harmonize_accent_hsv(h: f32, s: f32, v: f32) -> u32 {
    let h = h.rem_euclid(360.0);
    let mut s = s.clamp(0.42, 0.80);
    let mut v = v.clamp(0.74, 0.95);
    // Глубокий синий/индиго имеет низкую субъективную яркость на тёмном фоне — слегка осветляем
    if (215.0..=265.0).contains(&h) {
        v = v.max(0.84);
        s = s.min(0.74);
    } else if (45.0..=72.0).contains(&h) {
        // Ярко-жёлтый слегка приглушаем, чтобы не резал глаз
        s = s.min(0.76);
        v = v.min(0.94);
    }
    theme::hsv_to_rgb(h, s, v)
}

/// Извлекает доминирующий акцентный цвет из исходного SVG-текста (hex, `rgb()`, базовые именованные цвета).
fn extract_accent_from_svg(svg: &str) -> Option<u32> {
    let mut samples: Vec<u8> = Vec::new();
    let push_rgb = |samples: &mut Vec<u8>, rgb: u32| {
        samples.push((rgb & 0xFF) as u8);
        samples.push(((rgb >> 8) & 0xFF) as u8);
        samples.push(((rgb >> 16) & 0xFF) as u8);
        samples.push(0xFF);
    };

    let bytes = svg.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'#' {
            // Пропускаем ссылки вроде `url(#grad)` и `href="#id"`
            let prev = if i > 0 { bytes[i - 1] } else { 0 };
            let prefix_lower = svg[i.saturating_sub(6)..i].to_ascii_lowercase();
            let is_href = prefix_lower.ends_with("href=\"") || prefix_lower.ends_with("href='");
            if prev != b'(' && !is_href {
                let start = i + 1;
                let mut end = start;
                while end < len && bytes[end].is_ascii_hexdigit() {
                    end += 1;
                }
                let hex_len = end - start;
                let delim_ok = end == len
                    || matches!(
                        bytes[end],
                        b'"' | b'\'' | b';' | b')' | b',' | b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/'
                    );
                if delim_ok && hex_len == 6 {
                    if let Ok(rgb) = u32::from_str_radix(&svg[start..end], 16) {
                        push_rgb(&mut samples, rgb);
                    }
                    i = end;
                    continue;
                } else if delim_ok && hex_len == 3 {
                    let s = &svg[start..end];
                    if let (Some(r), Some(g), Some(b)) = (
                        hex_nibble(s.as_bytes()[0]),
                        hex_nibble(s.as_bytes()[1]),
                        hex_nibble(s.as_bytes()[2]),
                    ) {
                        let rgb = (((r as u32) * 17) << 16) | (((g as u32) * 17) << 8) | ((b as u32) * 17);
                        push_rgb(&mut samples, rgb);
                    }
                    i = end;
                    continue;
                }
            }
        } else if bytes[i..].len() >= 4
            && bytes[i..i + 3].eq_ignore_ascii_case(b"rgb")
            && (bytes[i + 3] == b'('
                || (bytes[i..].len() >= 5 && bytes[i + 3].eq_ignore_ascii_case(&b'a') && bytes[i + 4] == b'('))
        {
            let open = if bytes[i + 3] == b'(' { i + 3 } else { i + 4 };
            if let Some(rel_close) = svg[open + 1..].find(')') {
                let inner = &svg[open + 1..open + 1 + rel_close];
                let nums: Vec<u8> = inner
                    .split([',', ' ', '/'])
                    .filter(|p| !p.is_empty())
                    .take(3)
                    .filter_map(|p| p.trim().parse::<f32>().ok().map(|v| v.clamp(0.0, 255.0).round() as u8))
                    .collect();
                if nums.len() == 3 {
                    let rgb = ((nums[0] as u32) << 16) | ((nums[1] as u32) << 8) | (nums[2] as u32);
                    push_rgb(&mut samples, rgb);
                    i = open + 1 + rel_close + 1;
                    continue;
                }
            }
        }
        i += 1;
    }

    // Если hex/rgb не нашлось — проверим популярные именованные SVG-цвета в атрибутах
    if samples.is_empty() {
        let lower = svg.to_ascii_lowercase();
        const NAMED: &[(&str, u32)] = &[
            ("red", 0xE53935),
            ("crimson", 0xDC143C),
            ("tomato", 0xFF6347),
            ("coral", 0xFF7F50),
            ("orange", 0xFF9800),
            ("gold", 0xFFD700),
            ("yellow", 0xFFEB3B),
            ("green", 0x43A047),
            ("limegreen", 0x32CD32),
            ("teal", 0x009688),
            ("cyan", 0x00BCD4),
            ("dodgerblue", 0x1E90FF),
            ("royalblue", 0x4169E1),
            ("blue", 0x2196F3),
            ("indigo", 0x5C6BC0),
            ("purple", 0x8E24AA),
            ("violet", 0x9F8FE0),
            ("magenta", 0xE91E63),
            ("pink", 0xEC407A),
            ("white", 0xFFFFFF),
            ("black", 0x000000),
            ("gray", 0x808080),
            ("grey", 0x808080),
        ];
        for &(name, rgb) in NAMED {
            for attr in ["fill=", "stroke=", "stop-color="] {
                let pat_dq = format!("{attr}\"{name}\"");
                let pat_sq = format!("{attr}'{name}'");
                let pat_css = format!("{}:{name}", attr.trim_end_matches('='));
                if lower.contains(&pat_dq) || lower.contains(&pat_sq) || lower.contains(&pat_css) {
                    push_rgb(&mut samples, rgb);
                }
            }
        }
    }

    if samples.is_empty() {
        return None;
    }
    extract_accent_from_bgra(&samples)
}

/// Автоматический цвет акцента для папки по иконкам её вложенных вкладок.
/// Если папка пуста или у вкладок ещё нет извлечённых цветов — классический Violet.
pub fn auto_color_for_folder(folder: &DialFolder, favicons: &FaviconCache) -> u32 {
    let mut samples: Vec<u8> = Vec::with_capacity(folder.children.len() * 4);
    for ch in &folder.children {
        let host = extract_host_label(&ch.url);
        if let Some(rgb) = favicons.accent_color(&host) {
            samples.push((rgb & 0xFF) as u8);
            samples.push(((rgb >> 8) & 0xFF) as u8);
            samples.push(((rgb >> 16) & 0xFF) as u8);
            samples.push(0xFF);
        }
    }
    if samples.is_empty() {
        return TILE_COLOR_CLASSIC;
    }
    extract_accent_from_bgra(&samples).unwrap_or(TILE_COLOR_CLASSIC)
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((w, h))
}

/// Проверяет байты изображения и кодирует их в `data:image/...;base64,...`.
pub fn favicon_bytes_to_data_uri(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 16 || bytes.len() > MAX_FAVICON_BYTES {
        return None;
    }
    let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let (w, h) = png_dimensions(bytes)?;
        if w < 8 || h < 8 {
            return None;
        }
        "image/png"
    } else if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        "image/x-icon"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if let Ok(text) = std::str::from_utf8(bytes) {
        let lower = text.trim_start().to_ascii_lowercase();
        if (lower.starts_with("<svg") || (lower.starts_with("<?xml") && lower.contains("<svg")))
            && !lower.contains("<script")
        {
            "image/svg+xml"
        } else {
            return None;
        }
    } else {
        return None;
    };
    Some(format!("data:{mime};base64,{}", crate::ext_store::base64_encode(bytes)))
}

fn is_fetchable_host(host: &str) -> bool {
    !host.is_empty()
        && host.contains('.')
        && host != "localhost"
        && !host.starts_with("127.")
        && !host.starts_with("192.168.")
        && !host.starts_with("10.")
        && !host.starts_with('[')
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

/// Скачивает свежую иконку домена (вызывается в фоновом потоке).
pub fn fetch_favicon_data_uri(host: &str) -> Option<String> {
    let host = host.trim().to_ascii_lowercase();
    if !is_fetchable_host(&host) {
        return None;
    }
    let s2_url = format!("https://www.google.com/s2/favicons?domain={host}&sz=64");
    let s2_bytes = crate::ext_store::http_get_bytes(&s2_url, FAVICON_TIMEOUT_MS, MAX_FAVICON_BYTES);
    let s2_uri = s2_bytes.as_deref().and_then(favicon_bytes_to_data_uri);
    let s2_is_hires = s2_bytes
        .as_deref()
        .and_then(png_dimensions)
        .is_some_and(|(w, h)| w > 16 && h > 16);
    if s2_is_hires && s2_uri.is_some() {
        return s2_uri;
    }
    let direct_url = format!("https://{host}/favicon.ico");
    if let Some(bytes) = crate::ext_store::http_get_bytes(&direct_url, FAVICON_TIMEOUT_MS, MAX_FAVICON_BYTES)
        && let Some(uri) = favicon_bytes_to_data_uri(&bytes)
    {
        return Some(uri);
    }
    s2_uri
}

// ─────────── Сериализация состояния для home.html ───────────

/// Формирует JSON состояния главной страницы для отправки в `home.html`.
/// Для заблокированных PIN-кодом элементов реальные `url` и `children` не раскрываются.
pub fn build_client_state_json(
    settings: &Settings,
    store: &SpeedDialStore,
    favicons: &FaviconCache,
    unlocked: &HomeUnlocked,
    open_tabs: &[OpenTabHint],
) -> String {
    let mut s = String::with_capacity(512 + store.items.len() * 256);
    s.push_str("{\"lang\":");
    s.push_str(&json_quote(settings.lang.key()));
    s.push_str(",\"settings\":{\"max_cols\":");
    s.push_str(&settings.home_max_cols.to_string());
    s.push_str(",\"gap\":");
    s.push_str(&settings.home_tile_gap.to_string());
    s.push_str(",\"size\":");
    s.push_str(&json_quote(settings.home_tile_size.key()));
    s.push_str(",\"align\":");
    s.push_str(&json_quote(settings.home_grid_align.key()));
    s.push_str(",\"style\":");
    s.push_str(&json_quote(settings.home_tile_style.key()));
    s.push_str(",\"labels\":");
    s.push_str(&json_quote(settings.home_tile_labels.key()));
    s.push_str(",\"radius\":");
    s.push_str(&settings.home_tile_radius.to_string());
    s.push_str(",\"pin_blur\":");
    s.push_str(&settings.home_pin_blur.to_string());
    s.push_str(",\"pin_blur_px\":");
    s.push_str(&format!("{:.1}", pin_blur_px(settings.home_pin_blur)));
    s.push_str(",\"auto_accent\":");
    s.push_str(if settings.home_auto_accent { "true" } else { "false" });
    s.push_str(",\"anim_speed\":");
    s.push_str(&format!("{:.2}", settings.anim_speed.factor()));
    s.push_str("},\"accent_colors\":{\"classic\":");
    s.push_str(&json_quote(&theme::format_hex(TILE_COLOR_CLASSIC)));
    s.push_str(",\"gray\":");
    s.push_str(&json_quote(&theme::format_hex(TILE_COLOR_GRAY)));
    s.push_str("},\"items\":[");
    for (i, item) in store.items.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        match item {
            DialItem::Tile(t) => write_tile_client_json(&mut s, t, settings.home_auto_accent, favicons, unlocked),
            DialItem::Folder(f) => {
                let has_pin = f.pin.is_some();
                let pin_len = f.pin.as_ref().map_or(0, |p| p.len);
                let locked = has_pin && !unlocked.is_folder_unlocked(f.id);
                let auto_rgb = auto_color_for_folder(f, favicons);
                let resolved_color = f.accent.resolve_color(auto_rgb, settings.home_auto_accent);
                let color_str = resolved_color.map(theme::format_hex).unwrap_or_default();
                s.push_str("{\"kind\":\"folder\",\"id\":");
                s.push_str(&f.id.to_string());
                s.push_str(",\"title\":");
                s.push_str(&json_quote(&f.title));
                s.push_str(",\"accent\":");
                s.push_str(&json_quote(f.accent.key()));
                s.push_str(",\"effective_accent\":");
                s.push_str(&json_quote(f.accent.effective_key(settings.home_auto_accent)));
                s.push_str(",\"color\":");
                s.push_str(&json_quote(&color_str));
                s.push_str(",\"auto_color\":");
                s.push_str(&json_quote(&theme::format_hex(auto_rgb)));
                s.push_str(",\"has_pin\":");
                s.push_str(if has_pin { "true" } else { "false" });
                s.push_str(",\"pin_len\":");
                s.push_str(&pin_len.to_string());
                s.push_str(",\"locked\":");
                s.push_str(if locked { "true" } else { "false" });
                s.push_str(",\"count\":");
                s.push_str(&f.children.len().to_string());
                s.push_str(",\"preview\":[");
                for (pi, ch) in f.children.iter().take(4).enumerate() {
                    if pi > 0 {
                        s.push(',');
                    }
                    let ch_has_pin = ch.pin.is_some();
                    let ch_locked = ch_has_pin && !unlocked.is_tile_unlocked(ch.id);
                    let host = extract_host_label(&ch.url);
                    let ch_auto_rgb = favicons.accent_color(&host).unwrap_or(TILE_COLOR_CLASSIC);
                    let ch_color_str = ch
                        .accent
                        .resolve_color(ch_auto_rgb, settings.home_auto_accent)
                        .map(theme::format_hex)
                        .unwrap_or_default();
                    s.push_str("{\"title\":");
                    s.push_str(&json_quote(&ch.title));
                    s.push_str(",\"host\":");
                    s.push_str(&json_quote(&host));
                    s.push_str(",\"icon\":");
                    s.push_str(&json_quote(favicons.get(&host).unwrap_or("")));
                    s.push_str(",\"color\":");
                    s.push_str(&json_quote(&ch_color_str));
                    s.push_str(",\"locked\":");
                    s.push_str(if ch_locked { "true" } else { "false" });
                    s.push('}');
                }
                s.push_str("],\"children\":[");
                if !locked {
                    for (ci, ch) in f.children.iter().enumerate() {
                        if ci > 0 {
                            s.push(',');
                        }
                        write_tile_client_json(&mut s, ch, settings.home_auto_accent, favicons, unlocked);
                    }
                }
                s.push_str("]}");
            }
        }
    }
    s.push_str("],\"open_tabs\":[");
    for (i, tab) in open_tabs.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str("{\"title\":");
        s.push_str(&json_quote(&tab.title));
        s.push_str(",\"url\":");
        s.push_str(&json_quote(&tab.url));
        s.push_str(",\"host\":");
        s.push_str(&json_quote(&tab.host));
        s.push('}');
    }
    s.push_str("]}");
    s
}

fn write_tile_client_json(
    s: &mut String,
    t: &DialTile,
    auto_enabled: bool,
    favicons: &FaviconCache,
    unlocked: &HomeUnlocked,
) {
    let has_pin = t.pin.is_some();
    let pin_len = t.pin.as_ref().map_or(0, |p| p.len);
    let locked = has_pin && !unlocked.is_tile_unlocked(t.id);
    let host = extract_host_label(&t.url);
    let icon_color = favicons.accent_color(&host);
    let auto_rgb = icon_color.unwrap_or(TILE_COLOR_CLASSIC);
    let color_str = t
        .accent
        .resolve_color(auto_rgb, auto_enabled)
        .map(theme::format_hex)
        .unwrap_or_default();
    s.push_str("{\"kind\":\"tile\",\"id\":");
    s.push_str(&t.id.to_string());
    s.push_str(",\"title\":");
    s.push_str(&json_quote(&t.title));
    s.push_str(",\"host\":");
    s.push_str(&json_quote(&host));
    s.push_str(",\"icon\":");
    s.push_str(&json_quote(favicons.get(&host).unwrap_or("")));
    s.push_str(",\"url\":");
    if locked {
        s.push_str("\"\"");
    } else {
        s.push_str(&json_quote(&t.url));
    }
    s.push_str(",\"accent\":");
    s.push_str(&json_quote(t.accent.key()));
    s.push_str(",\"effective_accent\":");
    s.push_str(&json_quote(t.accent.effective_key(auto_enabled)));
    s.push_str(",\"color\":");
    s.push_str(&json_quote(&color_str));
    s.push_str(",\"auto_color\":");
    s.push_str(&json_quote(&theme::format_hex(auto_rgb)));
    s.push_str(",\"auto_from_icon\":");
    s.push_str(if icon_color.is_some() { "true" } else { "false" });
    s.push_str(",\"has_pin\":");
    s.push_str(if has_pin { "true" } else { "false" });
    s.push_str(",\"pin_len\":");
    s.push_str(&pin_len.to_string());
    s.push_str(",\"locked\":");
    s.push_str(if locked { "true" } else { "false" });
    s.push('}');
}

/// Генерирует полный HTML встроенной домашней страницы с начальным состоянием и IPC-токеном.
pub fn render_home_html(
    settings: &Settings,
    store: &SpeedDialStore,
    favicons: &FaviconCache,
    ipc_token: &str,
    unlocked: &HomeUnlocked,
    open_tabs: &[OpenTabHint],
) -> String {
    let lang = settings.lang;
    let state_json = build_client_state_json(settings, store, favicons, unlocked, open_tabs);
    let safe_state = escape_inline_script_json(&state_json);
    HOME_HTML_TEMPLATE
        .replace("{{LANG}}", lang.key())
        .replace("{{TITLE}}", i18n::tab_home(lang))
        .replace("{{IPC_TOKEN}}", &json_quote(ipc_token))
        .replace("{{INITIAL_STATE}}", &safe_state)
}

/// JS-скрипт мгновенного обновления уже открытой домашней страницы без перезагрузки.
/// Если задан `paint_seq`, страница уведомит хост (`cmd: "painted"`) после отрисовки кадра
/// для живого обновления фона под открытым окном параметров.
pub fn build_state_update_script(
    settings: &Settings,
    store: &SpeedDialStore,
    favicons: &FaviconCache,
    unlocked: &HomeUnlocked,
    open_tabs: &[OpenTabHint],
    paint_seq: Option<u64>,
) -> String {
    let state_json = build_client_state_json(settings, store, favicons, unlocked, open_tabs);
    let safe_json = escape_inline_script_json(&state_json);
    match paint_seq {
        Some(seq) => format!(
            "if(window.__violetHomeApplyState){{window.__violetHomeApplyState({safe_json},{seq});}}"
        ),
        None => format!(
            "if(window.__violetHomeApplyState){{window.__violetHomeApplyState({safe_json});}}"
        ),
    }
}

/// JS-скрипт ответа на асинхронный запрос от страницы (например, проверка PIN-кода или ошибка формы).
pub fn build_reply_script(req_id: u64, ok: bool, error: Option<&str>, extra_json: Option<&str>) -> String {
    let mut payload = format!("{{\"req_id\":{req_id},\"ok\":{}", if ok { "true" } else { "false" });
    if let Some(err) = error {
        payload.push_str(",\"error\":");
        payload.push_str(&json_quote(err));
    }
    if let Some(extra) = extra_json
        && !extra.is_empty()
    {
        payload.push(',');
        payload.push_str(extra);
    }
    payload.push('}');
    format!(
        "if(window.__violetHomeReply){{window.__violetHomeReply({});}}",
        escape_inline_script_json(&payload)
    )
}

fn escape_inline_script_json(json: &str) -> String {
    json.replace("</", "<\\/")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Генерирует 128-битный случайный hex-токен для защиты Home IPC от подделки сторонними страницами.
pub fn generate_ipc_token() -> String {
    match crypto::random_array::<16>() {
        Ok(bytes) => encode_hex(&bytes),
        Err(_) => {
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            format!("{t:032x}")
        }
    }
}

// ─────────── Вспомогательные функции (URL, цвет, hex) ───────────

pub fn normalize_url(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("Введите адрес сайта".into());
    }
    if s.len() > MAX_URL_LEN || s.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Некорректный адрес сайта".into());
    }
    if let Some((scheme, rest)) = s.split_once("://") {
        let lower = scheme.to_ascii_lowercase();
        if (lower != "http" && lower != "https") || rest.is_empty() {
            return Err("Поддерживаются только адреса http:// и https://".into());
        }
        return Ok(format!("{lower}://{rest}"));
    }
    // Блокируем опасные псевдосхемы без `://` (javascript:, data:, file:, about:, vbscript:)
    if let Some((before_colon, _)) = s.split_once(':') {
        let lower = before_colon.to_ascii_lowercase();
        if !lower.eq_ignore_ascii_case("localhost")
            && !lower.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            && !lower.starts_with('[')
        {
            return Err("Поддерживаются только адреса http:// и https://".into());
        }
    }
    if s.starts_with("localhost")
        || s.starts_with("127.")
        || s.starts_with("[::1]")
        || s.starts_with("0.0.0.0")
    {
        Ok(format!("http://{s}"))
    } else if s.contains('.') && !s.starts_with('.') && !s.ends_with('.') {
        Ok(format!("https://{s}"))
    } else {
        Err("Введите корректный адрес сайта (например, youtube.com)".into())
    }
}

/// Канонический ключ URL для проверки дубликатов закреплённых вкладок:
/// приводит схему и хост к нижнему регистру, убирает стандартный порт и одиночный
/// завершающий `/` в корне сайта (`https://Example.com/` == `https://example.com`).
pub fn canonical_url_key(raw: &str) -> Option<String> {
    let norm = normalize_url(raw).ok()?;
    let (scheme, rest) = norm.split_once("://")?;
    let split_idx = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority_raw = &rest[..split_idx];
    let suffix = &rest[split_idx..];

    let authority_lower = authority_raw.to_ascii_lowercase();
    let authority = match scheme {
        "http" => authority_lower.strip_suffix(":80").unwrap_or(&authority_lower),
        "https" => authority_lower.strip_suffix(":443").unwrap_or(&authority_lower),
        _ => authority_lower.as_str(),
    };
    let clean_suffix = if suffix == "/" { "" } else { suffix };
    Some(format!("{scheme}://{authority}{clean_suffix}"))
}

pub fn extract_host_label(url: &str) -> String {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        host_port.split(']').next().map(|s| format!("{s}]")).unwrap_or_else(|| host_port.into())
    } else {
        host_port.split(':').next().unwrap_or(host_port).to_string()
    };
    host.strip_prefix("www.").unwrap_or(&host).to_ascii_lowercase()
}

pub fn default_title_for_url(url: &str) -> String {
    let host = extract_host_label(url);
    if host.is_empty() {
        return "Site".into();
    }
    let primary = host.split('.').next().unwrap_or(&host);
    let mut chars = primary.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => host,
    }
}

fn clean_single_line(s: &str, max_chars: usize) -> String {
    let cleaned: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    cleaned.trim().chars().take(max_chars).collect()
}

fn clean_title(raw: &str, fallback: &str) -> String {
    let c = clean_single_line(raw, MAX_TITLE_LEN);
    if c.is_empty() { fallback.to_string() } else { c }
}

pub fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

// ─────────── Минималистичный строгий JSON-парсер (для диска и IPC) ───────────

pub enum JsonVal {
    Null,
    Bool(bool),
    Num(i64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(HashMap<String, JsonVal>),
}

impl Drop for JsonVal {
    fn drop(&mut self) {
        if let JsonVal::Str(s) = self {
            crypto::zeroize_string(s);
        }
    }
}

impl JsonVal {
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut p = JsonParser { bytes: s.as_bytes(), pos: 0, depth: 0 };
        let v = p.value()?;
        p.ws();
        if p.pos != p.bytes.len() {
            return Err("Лишние данные в JSON".into());
        }
        Ok(v)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsonVal::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            JsonVal::Num(n) if *n >= 0 => Some(*n as u64),
            _ => None,
        }
    }

    pub fn as_arr(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Arr(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_obj(&self) -> Option<&HashMap<String, JsonVal>> {
        match self {
            JsonVal::Obj(m) => Some(m),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn ws(&mut self) {
        while self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n') {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn value(&mut self) -> Result<JsonVal, String> {
        if self.depth > 32 {
            return Err("Слишком глубокий JSON".into());
        }
        self.ws();
        let b = self.peek().ok_or_else(|| "Неожиданный конец JSON".to_string())?;
        match b {
            b'"' => self.string().map(JsonVal::Str),
            b'{' => self.object(),
            b'[' => self.array(),
            b't' => self.literal(b"true", JsonVal::Bool(true)),
            b'f' => self.literal(b"false", JsonVal::Bool(false)),
            b'n' => self.literal(b"null", JsonVal::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err("Некорректный токен JSON".into()),
        }
    }

    fn literal(&mut self, lit: &[u8], val: JsonVal) -> Result<JsonVal, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err("Некорректный литерал JSON".into())
        }
    }

    fn number(&mut self) -> Result<JsonVal, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        let int_end = self.pos;
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..int_end]).map_err(|_| "Некорректное число".to_string())?;
        let n = s.parse::<i64>().unwrap_or(0);
        Ok(JsonVal::Num(n))
    }

    fn string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("Ожидалась строка JSON".into());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos).ok_or_else(|| "Незавершённый escape".to_string())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{08}'),
                    b'f' => out.push('\u{0C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let u1 = self.hex4()?;
                        if (0xD800..=0xDBFF).contains(&u1) {
                            if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err("Некорректная суррогатная пара".into());
                            }
                            self.pos += 2;
                            let u2 = self.hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&u2) {
                                return Err("Некорректная суррогатная пара".into());
                            }
                            let cp = 0x10000 + (((u1 as u32 - 0xD800) << 10) | (u2 as u32 - 0xDC00));
                            let ch = char::from_u32(cp).ok_or_else(|| "Некорректный Unicode".to_string())?;
                            out.push(ch);
                        } else {
                            let ch = char::from_u32(u1 as u32).ok_or_else(|| "Некорректный Unicode".to_string())?;
                            out.push(ch);
                        }
                    }
                    _ => return Err("Неизвестный escape в JSON".into()),
                }
            } else {
                let rest = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| "Некорректный UTF-8".to_string())?;
                let ch = rest.chars().next().ok_or_else(|| "Неожиданный конец строки".to_string())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("Незакрытая строка JSON".into())
    }

    fn hex4(&mut self) -> Result<u16, String> {
        let slice = self.bytes.get(self.pos..self.pos + 4).ok_or_else(|| "Незавершённый \\uXXXX".to_string())?;
        self.pos += 4;
        let s = std::str::from_utf8(slice).map_err(|_| "Некорректный \\uXXXX".to_string())?;
        u16::from_str_radix(s, 16).map_err(|_| "Некорректный \\uXXXX".to_string())
    }

    fn array(&mut self) -> Result<JsonVal, String> {
        self.pos += 1;
        self.depth += 1;
        let mut arr = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(JsonVal::Arr(arr));
        }
        loop {
            arr.push(self.value()?);
            self.ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(JsonVal::Arr(arr));
                }
                _ => return Err("Ожидалась ',' или ']' в массиве JSON".into()),
            }
        }
    }

    fn object(&mut self) -> Result<JsonVal, String> {
        self.pos += 1;
        self.depth += 1;
        let mut map = HashMap::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(JsonVal::Obj(map));
        }
        loop {
            self.ws();
            let key = self.string()?;
            self.ws();
            if self.peek() != Some(b':') {
                return Err("Ожидалось ':' в объекте JSON".into());
            }
            self.pos += 1;
            let val = self.value()?;
            map.insert(key, val);
            self.ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(JsonVal::Obj(map));
                }
                _ => return Err("Ожидалась ',' или '}' в объекте JSON".into()),
            }
        }
    }
}

/// Текст ошибки для пользователя на выбранном языке.
pub fn localize_error(err: &str, lang: Lang) -> String {
    if lang == Lang::Ru {
        return err.to_string();
    }
    match err {
        "Введите PIN-код" => "Enter a PIN code".into(),
        "PIN-код слишком длинный" => "PIN code is too long".into(),
        "PIN-код содержит недопустимые символы" => "PIN contains invalid characters".into(),
        "Введите адрес сайта" => "Enter a website URL".into(),
        "Некорректный адрес сайта" => "Invalid website URL".into(),
        "Поддерживаются только адреса http:// и https://" => "Only http:// and https:// URLs are supported".into(),
        "Введите корректный адрес сайта (например, youtube.com)" => "Enter a valid URL (e.g. youtube.com)".into(),
        "Введите название папки" => "Enter a folder name".into(),
        "Папка не найдена" => "Folder not found".into(),
        "Целевая папка не найдена" => "Target folder not found".into(),
        "Плитка не найдена" => "Tile not found".into(),
        _ => err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_normalization_and_safety_rejects_dangerous_schemes() {
        assert_eq!(normalize_url("youtube.com").unwrap(), "https://youtube.com");
        assert_eq!(normalize_url("https://github.com/rust-lang").unwrap(), "https://github.com/rust-lang");
        assert_eq!(normalize_url("localhost:3000/app").unwrap(), "http://localhost:3000/app");
        assert_eq!(extract_host_label("https://www.youtube.com/watch?v=1"), "youtube.com");
        assert_eq!(default_title_for_url("https://www.github.com/"), "Github");

        assert!(normalize_url("").is_err());
        assert!(normalize_url("javascript:alert(1)").is_err());
        assert!(normalize_url("data:text/html,<h1>hi</h1>").is_err());
        assert!(normalize_url("file:///C:/Windows/System32").is_err());
        assert!(normalize_url("not a url").is_err());
    }

    #[test]
    fn speed_dial_tiles_folders_pins_and_disk_roundtrip() {
        let mut store = SpeedDialStore::empty();

        let t1 = store
            .add_tile("YouTube", "youtube.com", Some(TileAccent::Gray), None, Some("1234"))
            .unwrap();
        let f1 = store.add_folder("Работа", Some(TileAccent::Classic), Some("9876")).unwrap();
        let t2 = store.add_tile("", "github.com/violet", Some(TileAccent::None), Some(f1), None).unwrap();
        let t3 = store.add_tile("Почта", "mail.example.com", None, Some(f1), Some("0000")).unwrap();

        assert!(store.verify_tile_pin(t1, None, "1234"));
        assert!(!store.verify_tile_pin(t1, None, "0000"));
        assert!(store.verify_folder_pin(f1, "9876"));
        assert!(!store.verify_folder_pin(f1, "1234"));
        assert!(store.verify_tile_pin(t3, Some(f1), "0000"));

        // Сериализация на диск не содержит открытых PIN-кодов и полностью восстанавливается
        let json = store.serialize();
        assert!(!json.contains("\"1234\""));
        assert!(!json.contains("\"9876\""));
        let mut loaded = SpeedDialStore::parse(&json).unwrap();
        assert_eq!(loaded.items.len(), 2);
        assert_eq!(loaded.find_tile(t1, None).unwrap().accent, TileAccent::Gray);
        assert_eq!(loaded.find_folder(f1).unwrap().accent, TileAccent::Classic);
        assert_eq!(loaded.find_tile(t2, Some(f1)).unwrap().accent, TileAccent::None);
        assert_eq!(loaded.find_tile(t3, Some(f1)).unwrap().accent, TileAccent::Default);
        assert!(loaded.verify_tile_pin(t1, None, "1234"));
        assert!(loaded.verify_folder_pin(f1, "9876"));
        assert_eq!(loaded.find_folder(f1).unwrap().children.len(), 2);
        assert_eq!(loaded.find_tile(t2, Some(f1)).unwrap().title, "Github");

        // Legacy-запись со старым hex-полем `color` безопасно мигрирует на TileAccent::Default
        let legacy_hex = r##"{"version":1,"next_id":3,"items":[{"kind":"tile","id":1,"title":"Old","url":"https://old.example","color":"#5CA8FF"}]}"##;
        let legacy_parsed = SpeedDialStore::parse(legacy_hex).unwrap();
        assert_eq!(legacy_parsed.find_tile(1, None).unwrap().accent, TileAccent::Default);

        // Legacy-запись папки без поля `len` автоматически мигрирует длину при первом успешном вводе PIN
        let legacy_json = json.replace(",\"len\":4", "");
        let mut legacy_store = SpeedDialStore::parse(&legacy_json).unwrap();
        assert_eq!(legacy_store.find_folder(f1).unwrap().pin.as_ref().unwrap().len, 0);
        assert!(legacy_store.verify_folder_pin(f1, "9876"));
        assert_eq!(legacy_store.find_folder(f1).unwrap().pin.as_ref().unwrap().len, 4);
        assert!(legacy_store.serialize().contains("\"len\":4"));

        // В клиентском состоянии заблокированные элементы скрывают URL и children
        let settings = Settings::default();
        let mut favs = FaviconCache::empty();
        favs.set_and_save("youtube.com", "data:image/png;base64,AAAA".into());
        let locked_view =
            build_client_state_json(&loaded_settings(&settings), &loaded, &favs, &HomeUnlocked::default(), &[]);
        assert!(!locked_view.contains("https://youtube.com"));
        assert!(!locked_view.contains("https://github.com/violet"));
        assert!(locked_view.contains("\"locked\":true"));
        assert!(locked_view.contains("\"pin_len\":4"));
        assert!(locked_view.contains("\"auto_accent\":true"));
        assert!(locked_view.contains("\"accent\":\"gray\""));
        assert!(locked_view.contains("data:image/png;base64,AAAA"));

        // После разблокировки URL и дети становятся доступны; у плитки с None — пустой color
        let mut unlocked = HomeUnlocked::default();
        unlocked.tiles.insert(t1);
        unlocked.folders.insert(f1);
        let unlocked_view = build_client_state_json(&settings, &loaded, &favs, &unlocked, &[]);
        assert!(unlocked_view.contains("https://youtube.com"));
        assert!(unlocked_view.contains("https://github.com/violet"));
        assert!(unlocked_view.contains("\"effective_accent\":\"none\",\"color\":\"\""));
        // Дочерняя плитка t3 внутри разблокированной папки всё ещё защищена своим PIN
        assert!(!unlocked_view.contains("https://mail.example.com"));
    }

    #[test]
    fn auto_accent_extracts_brand_color_handles_monochrome_and_respects_global_toggle() {
        // 1. Красная иконка с белым центром (как YouTube): белый игнорируется, выигрывает красный
        let mut red_bgra = Vec::new();
        for _ in 0..80 {
            red_bgra.extend_from_slice(&[0x00, 0x00, 0xFF, 0xFF]); // BGRA = red
        }
        for _ in 0..20 {
            red_bgra.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]); // white play glyph
        }
        let red_accent = extract_accent_from_bgra(&red_bgra).expect("red accent");
        let (rh, rs, rv) = theme::rgb_to_hsv(red_accent);
        assert!(rh < 15.0 || rh > 345.0, "expected red hue, got {rh}");
        assert!(rs >= 0.42 && rv >= 0.74, "expected vivid dark-theme red: s={rs}, v={rv}");

        // 2. Монохромная чёрно-белая иконка (как GitHub) → серый акцент TILE_COLOR_GRAY
        let mut mono_bgra = Vec::new();
        for _ in 0..50 {
            mono_bgra.extend_from_slice(&[0x10, 0x10, 0x10, 0xFF]);
            mono_bgra.extend_from_slice(&[0xFA, 0xFA, 0xFA, 0xFF]);
        }
        assert_eq!(extract_accent_from_bgra(&mono_bgra), Some(TILE_COLOR_GRAY));

        // 3. SVG-фавиконка с фирменным зелёным и белой буквой (как Spotify)
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg"><circle fill="#1DB954"/><path fill="#FFFFFF"/></svg>"##;
        let svg_uri = format!(
            "data:image/svg+xml;base64,{}",
            crate::ext_store::base64_encode(svg.as_bytes())
        );
        let green_accent = extract_accent_from_data_uri(&svg_uri).expect("svg green accent");
        let (gh, _, _) = theme::rgb_to_hsv(green_accent);
        assert!((110.0..=165.0).contains(&gh), "expected green hue from SVG, got {gh}");

        // 4. Реальный PNG декодируется через WIC, кэшируется в FaviconCache и задаёт автоцвет папки
        let mut png_pixels = vec![0u8; 8 * 8 * 4];
        for px in png_pixels.chunks_exact_mut(4) {
            px[0] = 0x2A; // R
            px[1] = 0xAB; // G
            px[2] = 0xEE; // B (Telegram blue)
            px[3] = 0xFF; // A
        }
        let png_bytes = make_test_rgba_png(8, 8, &png_pixels);
        let png_uri = favicon_bytes_to_data_uri(&png_bytes).expect("valid 8x8 png");
        let blue_accent = extract_accent_from_data_uri(&png_uri).expect("wic png blue accent");
        let (bh, _, _) = theme::rgb_to_hsv(blue_accent);
        assert!((185.0..=225.0).contains(&bh), "expected blue hue from WIC PNG, got {bh}");

        // 5. Глобальная настройка home_auto_accent управляет Default-плитками, но не ломает явный выбор
        let mut store = SpeedDialStore::empty();
        store.add_tile("Spotify", "https://spotify.com", None, None, None).unwrap();
        store.add_tile("Plain", "https://plain.example", Some(TileAccent::None), None, None).unwrap();
        store.add_tile("ExplicitAuto", "https://spotify.com/app", Some(TileAccent::Auto), None, None).unwrap();
        let fid = store.add_folder("Chat", None, None).unwrap();
        store.add_tile("Telegram", "https://t.me", None, Some(fid), None).unwrap();

        let mut favs = FaviconCache::empty();
        favs.set_and_save("spotify.com", svg_uri);
        favs.set_and_save("t.me", png_uri);
        assert_eq!(favs.accent_color("spotify.com"), Some(green_accent));
        assert_eq!(favs.accent_color("t.me"), Some(blue_accent));
        assert_eq!(auto_color_for_folder(store.find_folder(fid).unwrap(), &favs), blue_accent);

        let green_hex = theme::format_hex(green_accent);
        let blue_hex = theme::format_hex(blue_accent);
        let classic_hex = theme::format_hex(TILE_COLOR_CLASSIC);

        let s_on = Settings { home_auto_accent: true, ..Settings::default() };
        let view_on = build_client_state_json(&s_on, &store, &favs, &HomeUnlocked::default(), &[]);
        assert!(view_on.contains(&format!("\"effective_accent\":\"auto\",\"color\":\"{green_hex}\"")));
        assert!(view_on.contains(&format!("\"effective_accent\":\"auto\",\"color\":\"{blue_hex}\"")));
        assert!(view_on.contains("\"effective_accent\":\"none\",\"color\":\"\""));

        let s_off = Settings { home_auto_accent: false, ..Settings::default() };
        let view_off = build_client_state_json(&s_off, &store, &favs, &HomeUnlocked::default(), &[]);
        assert!(view_off.contains(&format!("\"effective_accent\":\"classic\",\"color\":\"{classic_hex}\"")));
        // Явный TileAccent::Auto продолжает брать цвет по иконке даже при выключенном глобальном авто
        assert!(view_off.contains(&format!("\"accent\":\"auto\",\"effective_accent\":\"auto\",\"color\":\"{green_hex}\"")));
    }

    fn make_test_rgba_png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &byte in data {
                crc ^= byte as u32;
                for _ in 0..8 {
                    crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            !crc
        }
        fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(ty);
            out.extend_from_slice(data);
            let mut buf = Vec::with_capacity(4 + data.len());
            buf.extend_from_slice(ty);
            buf.extend_from_slice(data);
            out.extend_from_slice(&crc32(&buf).to_be_bytes());
        }
        fn adler32(data: &[u8]) -> u32 {
            let (mut s1, mut s2) = (1u32, 0u32);
            for &b in data {
                s1 = (s1 + b as u32) % 65521;
                s2 = (s2 + s1) % 65521;
            }
            (s2 << 16) | s1
        }
        let mut out = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        chunk(&mut out, b"IHDR", &ihdr);
        let row_bytes = (w as usize) * 4;
        let mut raw = Vec::with_capacity((row_bytes + 1) * (h as usize));
        for y in 0..h as usize {
            raw.push(0); // filter = None
            raw.extend_from_slice(&rgba[y * row_bytes..(y + 1) * row_bytes]);
        }
        let len = raw.len() as u16;
        let nlen = !len;
        let mut zlib = vec![0x78, 0x01, 0x01];
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&nlen.to_le_bytes());
        zlib.extend_from_slice(&raw);
        zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
        chunk(&mut out, b"IDAT", &zlib);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn favicon_validation_and_disk_cache_roundtrip() {
        // Валидный заголовок PNG 32x32
        let mut png = Vec::from(&b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR"[..]);
        png.extend_from_slice(&32u32.to_be_bytes());
        png.extend_from_slice(&32u32.to_be_bytes());
        let uri = favicon_bytes_to_data_uri(&png).expect("valid png");
        assert!(uri.starts_with("data:image/png;base64,"));

        // Некорректные данные и SVG со скриптом отклоняются
        assert!(favicon_bytes_to_data_uri(b"not an image at all").is_none());
        assert!(favicon_bytes_to_data_uri(b"<svg><script>alert(1)</script></svg>").is_none());

        let tmp_dir = std::env::temp_dir().join(format!("violet_fav_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let mut cache = FaviconCache::load_from_dir(&tmp_dir, &[]);
        assert!(cache.set_and_save("Example.COM", uri.clone()));
        assert!(!cache.set_and_save("example.com", uri.clone()));

        let reloaded = FaviconCache::load_from_dir(&tmp_dir, &["example.com".into()]);
        assert_eq!(reloaded.get("example.com"), Some(uri.as_str()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    fn loaded_settings(s: &Settings) -> Settings {
        s.clone()
    }

    #[test]
    fn move_items_between_root_and_folder_and_delete_keep_children() {
        let mut store = SpeedDialStore::empty();
        let t1 = store.add_tile("One", "one.example.com", None, None, None).unwrap();
        let f1 = store.add_folder("Docs", None, None).unwrap();
        let t2 = store.add_tile("Two", "two.example.com", None, None, None).unwrap();

        // Перенос плитки t2 в папку f1
        assert!(store.move_item(false, t2, None, Some(f1), None));
        assert_eq!(store.items.len(), 2);
        assert_eq!(store.find_folder(f1).unwrap().children.len(), 1);
        assert_eq!(store.find_folder(f1).unwrap().children[0].id, t2);

        // Перенос t1 в начало папки f1
        assert!(store.move_item(false, t1, None, Some(f1), Some(0)));
        let ch = &store.find_folder(f1).unwrap().children;
        assert_eq!(ch.iter().map(|t| t.id).collect::<Vec<_>>(), vec![t1, t2]);

        // Удаление папки с выносом детей на главный уровень
        assert!(store.delete_folder(f1, true));
        assert_eq!(store.items.len(), 2);
        assert!(store.find_tile(t1, None).is_some());
        assert!(store.find_tile(t2, None).is_some());
    }

    #[test]
    fn pin_blur_px_scales_smoothly() {
        assert_eq!(pin_blur_px(0), 0.0);
        assert!((pin_blur_px(50) - 12.0).abs() < 0.01);
        assert!((pin_blur_px(100) - 24.0).abs() < 0.01);
        assert!((pin_blur_px(999) - 24.0).abs() < 0.01);
    }

    #[test]
    fn state_update_script_passes_optional_paint_seq() {
        let settings = Settings::default();
        let store = SpeedDialStore::empty();
        let favicons = FaviconCache::empty();
        let unlocked = HomeUnlocked::default();
        let plain = build_state_update_script(&settings, &store, &favicons, &unlocked, &[], None);
        assert!(plain.contains("window.__violetHomeApplyState("));
        assert!(plain.ends_with(");}"));

        let with_seq = build_state_update_script(&settings, &store, &favicons, &unlocked, &[], Some(42));
        assert!(with_seq.ends_with(",42);}"));
    }

    #[test]
    fn toggle_pin_by_url_pins_unpins_and_respects_pin_locks() {
        let mut store = SpeedDialStore::empty();
        assert_eq!(store.pin_status("https://example.com/"), PinStatus::NotPinned);

        // Первое нажатие закрепляет плитку
        let first = store.toggle_pin_by_url("Example", "https://Example.com/").unwrap();
        assert!(first.is_some());
        assert_eq!(store.items.len(), 1);
        assert_eq!(store.pin_status("https://example.com"), PinStatus::PinnedUnlocked);
        assert_eq!(store.pin_status("https://EXAMPLE.COM:443/"), PinStatus::PinnedUnlocked);

        // Повторное нажатие открепляет плитку (без дублей)
        let second = store.toggle_pin_by_url("Example", "https://example.com").unwrap();
        assert!(second.is_none());
        assert!(store.items.is_empty());
        assert_eq!(store.pin_status("https://example.com/"), PinStatus::NotPinned);

        // Закрепляем снова и проверяем, что другая страница на том же домене независима
        assert!(store.toggle_pin_by_url("Example", "https://example.com/").unwrap().is_some());
        assert_eq!(store.pin_status("https://example.com/docs"), PinStatus::NotPinned);
        assert!(store.toggle_pin_by_url("Docs", "https://example.com/docs").unwrap().is_some());
        assert_eq!(store.items.len(), 2);

        // Плитка внутри обычной папки открепляется через toggle_pin_by_url (папка остаётся)
        let folder_id = store.add_folder("Work", None, None).unwrap();
        store.add_tile("Rust", "https://www.rust-lang.org/", None, Some(folder_id), None).unwrap();
        assert_eq!(store.pin_status("https://www.rust-lang.org"), PinStatus::PinnedUnlocked);
        assert!(store.toggle_pin_by_url("Rust", "https://www.rust-lang.org").unwrap().is_none());
        assert_eq!(store.pin_status("https://www.rust-lang.org/"), PinStatus::NotPinned);
        assert!(store.find_folder(folder_id).is_some());

        // Защищённая PIN-кодом плитка определяется как PinnedLocked и не удаляется без PIN
        store.add_tile("Secret", "https://secret.example/", None, None, Some("1234")).unwrap();
        assert_eq!(store.pin_status("https://secret.example"), PinStatus::PinnedLocked);
        assert!(store.contains_url("https://secret.example/"));
        assert!(store.toggle_pin_by_url("Secret", "https://secret.example/").unwrap().is_none());
        assert_eq!(store.pin_status("https://secret.example/"), PinStatus::PinnedLocked);
    }
}
