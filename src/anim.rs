//! Анимации, не зависящие от частоты кадров.
//! Экспоненциальное приближение к цели: одинаково выглядит на 60, 144 и 160 Гц,
//! просто на 160 Гц промежуточных кадров больше — отсюда плавность.

use std::sync::atomic::{AtomicU32, Ordering};

/// Общий множитель скорости анимаций (параметр «Скорость анимаций»)
static SPEED: AtomicU32 = AtomicU32::new(0x3F80_0000); // 1.0f32

pub fn set_speed(factor: f32) {
    SPEED.store(factor.to_bits(), Ordering::Relaxed);
}

pub fn speed() -> f32 {
    f32::from_bits(SPEED.load(Ordering::Relaxed))
}

#[derive(Clone, Copy, Debug)]
pub struct Anim {
    pub value: f32,
    pub target: f32,
    /// Скорость, 1/с. ~18 → 95% пути примерно за 170 мс.
    rate: f32,
}

impl Anim {
    pub const fn new(value: f32, rate: f32) -> Self {
        Self { value, target: value, rate }
    }

    pub fn set(&mut self, target: f32) {
        self.target = target;
    }

    /// Мгновенно, без анимации
    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
    }

    /// Шаг анимации. Возвращает true, если ещё не дошли до цели.
    pub fn step(&mut self, dt: f32) -> bool {
        let diff = self.target - self.value;
        // Порог: меньше четверти пикселя / 0.1% — считаем, что приехали
        if diff.abs() < 0.001 * self.target.abs().max(1.0) {
            self.value = self.target;
            return false;
        }
        self.value += diff * (1.0 - (-self.rate * speed() * dt).exp());
        true
    }
}

pub const FAST: f32 = 26.0; // наведение, нажатия
pub const NORMAL: f32 = 18.0; // вкладки, раскладка

/// Пружина с критическим затуханием — для того, что ездит по экрану.
/// В отличие от `Anim`, трогается плавно: скорость в начале нулевая, нарастает и мягко
/// гаснет, без перелёта. (У `Anim` самая большая скорость в первом же кадре — быстрый
/// предмет от этого дёргается и «двоится».) Цель можно сменить на ходу: скорость
/// сохраняется, движение не рвётся. Шаг точный (аналитическое решение) — не зависит от FPS.
#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub value: f32,
    pub target: f32,
    pub velocity: f32,
    /// Собственная частота, 1/с: ω = 20 → 95% пути примерно за 240 мс
    pub omega: f32,
    /// Ближе этого к цели (и почти без скорости) — приехали. По умолчанию десятая доля
    /// пикселя; для долей 0..1 (прозрачность и т.п.) — меньше, см. `with_eps`.
    pub eps: f32,
}

impl Spring {
    pub const fn new(value: f32, omega: f32) -> Self {
        Self { value, target: value, velocity: 0.0, omega, eps: 0.1 }
    }

    pub const fn with_eps(mut self, eps: f32) -> Self {
        self.eps = eps;
        self
    }

    /// Мгновенно, без анимации
    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    /// Шаг анимации. Возвращает true, если ещё в движении.
    pub fn step(&mut self, dt: f32) -> bool {
        let y = self.value - self.target;
        // У цели и почти стоит — приехали (десятую долю пикселя глаз не видит)
        if y.abs() < self.eps && self.velocity.abs() < 20.0 * self.eps {
            self.snap(self.target);
            return false;
        }
        // y(t) = (y0 + (v0 + ω·y0)·t)·e^(−ωt)
        let w = self.omega * speed();
        let c = self.velocity + w * y;
        let e = (-w * dt).exp();
        self.value = self.target + (y + c * dt) * e;
        self.velocity = (self.velocity - w * c * dt) * e;
        true
    }
}
