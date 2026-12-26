//! Интеграция с ПИН-кодом Windows (Windows Hello) для менеджера паролей.
//!
//! - `check_availability_blocking` / `spawn_check_availability` проверяют через WinRT
//!   `UserConsentVerifier::CheckAvailabilityAsync`, настроен ли у текущего пользователя
//!   ПИН-код Windows (или биометрия Windows Hello, которая в Windows всегда опирается на ПИН-код).
//!   Обычный пароль учётной записи Windows без ПИН-кода возвращает `Unavailable`.
//! - `request_verification_for_window` запускает системный диалог Windows Hello,
//!   привязанный к `HWND` окна браузера через `IUserConsentVerifierInterop`,
//!   полностью асинхронно без блокировки UI-потока.

use std::sync::{Arc, Mutex};

use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::{
    IUserConsentVerifierInterop, RO_INIT_MULTITHREADED, RO_INIT_SINGLETHREADED, RoInitialize,
    RoUninitialize,
};
use windows_core::HSTRING;
use windows_future::IAsyncOperation;

/// Состояние доступности ПИН-кода Windows (Windows Hello) на этом ПК.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum HelloAvailability {
    /// Проверка ещё выполняется
    #[default]
    Unknown,
    /// ПИН-код Windows (или биометрия Windows Hello) настроен и доступен
    Available,
    /// ПИН-код Windows не настроен или отключён политикой/устройством
    Unavailable,
}

impl HelloAvailability {
    pub fn is_available(self) -> bool {
        self == Self::Available
    }
}

/// Результат интерактивного подтверждения через Windows Hello.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VerifyOutcome {
    /// Пользователь успешно прошёл проверку ПИН-кодом или биометрией
    Verified,
    /// Пользователь отменил диалог
    Canceled,
    /// Windows Hello / ПИН-код не настроен, отсутствует или отключён политикой
    NotConfigured,
    /// Устройство проверки временно занято
    Busy,
    /// Превышено число попыток ввода
    RetriesExhausted,
    /// Внутренняя ошибка вызова WinRT / COM
    Failed,
}

/// Удерживает `IAsyncOperation` Windows Hello живым в UI-потоке до прихода результата.
pub struct PendingHelloPrompt(#[allow(dead_code)] IAsyncOperation<UserConsentVerificationResult>);

/// Синхронная проверка доступности Windows Hello (вызывать только из фонового потока).
pub fn check_availability_blocking() -> HelloAvailability {
    let ro_ok = unsafe { RoInitialize(RO_INIT_MULTITHREADED).is_ok() };
    let res = UserConsentVerifier::CheckAvailabilityAsync().and_then(|op| op.join());
    if ro_ok {
        unsafe { RoUninitialize() };
    }
    match res {
        Ok(UserConsentVerifierAvailability::Available) => HelloAvailability::Available,
        _ => HelloAvailability::Unavailable,
    }
}

/// Асинхронная проверка наличия ПИН-кода Windows в отдельном потоке.
pub fn spawn_check_availability(done: impl FnOnce(HelloAvailability) + Send + 'static) {
    let slot = Arc::new(Mutex::new(Some(done)));
    let slot_bg = slot.clone();
    let spawn_res = std::thread::Builder::new().name("win-hello-check".into()).spawn(move || {
        let avail = check_availability_blocking();
        if let Some(cb) = slot_bg.lock().ok().and_then(|mut g| g.take()) {
            cb(avail);
        }
    });
    if spawn_res.is_err()
        && let Some(cb) = slot.lock().ok().and_then(|mut g| g.take())
    {
        cb(HelloAvailability::Unavailable);
    }
}

/// Запрашивает подтверждение ПИН-кодом / биометрией Windows Hello с привязкой к окну `hwnd`.
///
/// Должна вызываться из UI-потока (STA), владеющего `hwnd`. Не блокирует цикл сообщений:
/// после закрытия системного диалога вызывает `done` с результатом. Возвращённый
/// `PendingHelloPrompt` нужно хранить в UI-потоке до завершения операции.
pub fn request_verification_for_window(
    hwnd: Option<HWND>,
    message: &str,
    done: impl FnOnce(VerifyOutcome) + Send + 'static,
) -> Option<PendingHelloPrompt> {
    // На UI-потоке winit обычно уже вызван OleInitialize (STA); гарантируем инициализацию WinRT.
    let _ = unsafe { RoInitialize(RO_INIT_SINGLETHREADED) };

    let slot = Arc::new(Mutex::new(Some(done)));
    let slot_cb = slot.clone();
    let msg = HSTRING::from(message);

    let op_res: windows_core::Result<IAsyncOperation<UserConsentVerificationResult>> =
        match hwnd.filter(|h| !h.is_invalid()) {
            Some(h) => (|| unsafe {
                let interop: IUserConsentVerifierInterop =
                    windows_core::factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
                interop.RequestVerificationForWindowAsync(h, &msg)
            })(),
            None => UserConsentVerifier::RequestVerificationAsync(&msg),
        };

    match op_res {
        Ok(op) => {
            let hooked = op.when(move |r| {
                let outcome = match r {
                    Ok(UserConsentVerificationResult::Verified) => VerifyOutcome::Verified,
                    Ok(UserConsentVerificationResult::Canceled) => VerifyOutcome::Canceled,
                    Ok(UserConsentVerificationResult::NotConfiguredForUser)
                    | Ok(UserConsentVerificationResult::DeviceNotPresent)
                    | Ok(UserConsentVerificationResult::DisabledByPolicy) => VerifyOutcome::NotConfigured,
                    Ok(UserConsentVerificationResult::DeviceBusy) => VerifyOutcome::Busy,
                    Ok(UserConsentVerificationResult::RetriesExhausted) => VerifyOutcome::RetriesExhausted,
                    _ => VerifyOutcome::Failed,
                };
                if let Some(cb) = slot_cb.lock().ok().and_then(|mut g| g.take()) {
                    cb(outcome);
                }
            });
            if hooked.is_ok() {
                return Some(PendingHelloPrompt(op));
            }
        }
        Err(_) => {}
    }

    if let Some(cb) = slot.lock().ok().and_then(|mut g| g.take()) {
        cb(VerifyOutcome::Failed);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

    #[test]
    fn availability_check_and_sta_interop_factory_work() {
        let avail = check_availability_blocking();
        assert!(matches!(avail, HelloAvailability::Available | HelloAvailability::Unavailable));

        // Проверяем в отдельном STA-потоке (как у главного окна winit), что фабрика
        // IUserConsentVerifierInterop успешно активируется без RO_E_UNINITIALIZED.
        let ok = std::thread::spawn(|| unsafe {
            let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let ro_ok = RoInitialize(RO_INIT_SINGLETHREADED).is_ok();
            let factory_res = windows_core::factory::<UserConsentVerifier, IUserConsentVerifierInterop>();
            if ro_ok {
                RoUninitialize();
            }
            if com_ok {
                CoUninitialize();
            }
            factory_res.is_ok()
        })
        .join()
        .unwrap();
        assert!(ok, "IUserConsentVerifierInterop activation factory failed on STA thread");
    }
}
