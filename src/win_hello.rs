//! Интеграция с системной аутентификацией пользователя для менеджера паролей:
//! - Windows: ПИН-код / биометрия Windows Hello (`UserConsentVerifier` + `IUserConsentVerifierInterop`).
//! - macOS: Touch ID / Apple Watch / пароль учётной записи macOS (`LocalAuthentication` `LAContext`).

use std::sync::{Arc, Mutex};

/// Состояние доступности системной аутентификации (Windows Hello / Touch ID).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum HelloAvailability {
    /// Проверка ещё выполняется
    #[default]
    Unknown,
    /// Системная проверка (ПИН-код Windows или Touch ID / пароль macOS) доступна
    Available,
    /// Не настроена или отключена политикой/устройством
    Unavailable,
}

impl HelloAvailability {
    pub fn is_available(self) -> bool {
        self == Self::Available
    }
}

/// Результат интерактивного подтверждения через Windows Hello / macOS LocalAuthentication.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VerifyOutcome {
    /// Пользователь успешно прошёл проверку
    Verified,
    /// Пользователь отменил диалог
    Canceled,
    /// Системная проверка не настроена, отсутствует или отключена политикой
    NotConfigured,
    /// Устройство проверки временно занято
    Busy,
    /// Превышено число попыток ввода
    RetriesExhausted,
    /// Внутренняя ошибка системного вызова
    Failed,
}

/// Асинхронная проверка доступности системной аутентификации в отдельном потоке.
pub fn spawn_check_availability(done: impl FnOnce(HelloAvailability) + Send + 'static) {
    let slot = Arc::new(Mutex::new(Some(done)));
    let slot_bg = slot.clone();
    let spawn_res = std::thread::Builder::new().name("sys-auth-check".into()).spawn(move || {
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

#[cfg(target_os = "windows")]
mod imp {
    use super::*;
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

    /// Удерживает `IAsyncOperation` Windows Hello живым в UI-потоке до прихода результата.
    pub struct PendingHelloPrompt(#[allow(dead_code)] IAsyncOperation<UserConsentVerificationResult>);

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

    pub fn request_verification_for_window(
        hwnd: Option<HWND>,
        message: &str,
        done: impl FnOnce(VerifyOutcome) + Send + 'static,
    ) -> Option<PendingHelloPrompt> {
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
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::{NSError, NSString};

    /// `LAPolicyDeviceOwnerAuthentication = 2` (Touch ID, Apple Watch или пароль пользователя macOS).
    const LA_POLICY_DEVICE_OWNER_AUTH: isize = 2;

    /// Удерживает `LAContext` живым, пока открыт системный диалог Touch ID / пароля macOS.
    pub struct PendingHelloPrompt(#[allow(dead_code)] Retained<AnyObject>);

    pub fn check_availability_blocking() -> HelloAvailability {
        unsafe {
            let Some(cls) = AnyClass::get(c"LAContext") else {
                return HelloAvailability::Unavailable;
            };
            let ctx: Option<Retained<AnyObject>> = msg_send![cls, new];
            let Some(ctx) = ctx else {
                return HelloAvailability::Unavailable;
            };
            let mut err: *mut NSError = std::ptr::null_mut();
            let ok: Bool = msg_send![
                &*ctx,
                canEvaluatePolicy: LA_POLICY_DEVICE_OWNER_AUTH,
                error: &mut err
            ];
            if ok.as_bool() {
                HelloAvailability::Available
            } else {
                HelloAvailability::Unavailable
            }
        }
    }

    pub fn request_verification_for_window(
        _hwnd: Option<()>,
        message: &str,
        done: impl FnOnce(VerifyOutcome) + Send + 'static,
    ) -> Option<PendingHelloPrompt> {
        let slot = Arc::new(Mutex::new(Some(done)));
        let slot_cb = slot.clone();
        unsafe {
            let Some(cls) = AnyClass::get(c"LAContext") else {
                if let Some(cb) = slot.lock().ok().and_then(|mut g| g.take()) {
                    cb(VerifyOutcome::NotConfigured);
                }
                return None;
            };
            let ctx: Option<Retained<AnyObject>> = msg_send![cls, new];
            let Some(ctx) = ctx else {
                if let Some(cb) = slot.lock().ok().and_then(|mut g| g.take()) {
                    cb(VerifyOutcome::Failed);
                }
                return None;
            };
            let reason = NSString::from_str(message);
            let reply = RcBlock::new(move |success: Bool, err: *mut NSError| {
                let outcome = if success.as_bool() {
                    VerifyOutcome::Verified
                } else if !err.is_null() {
                    let code: isize = (*err).code();
                    match code {
                        -2 | -4 | -9 => VerifyOutcome::Canceled,
                        -5 | -6 | -7 => VerifyOutcome::NotConfigured,
                        -8 => VerifyOutcome::RetriesExhausted,
                        _ => VerifyOutcome::Failed,
                    }
                } else {
                    VerifyOutcome::Failed
                };
                if let Some(cb) = slot_cb.lock().ok().and_then(|mut g| g.take()) {
                    cb(outcome);
                }
            });
            let _: () = msg_send![
                &*ctx,
                evaluatePolicy: LA_POLICY_DEVICE_OWNER_AUTH,
                localizedReason: &*reason,
                reply: &*reply
            ];
            Some(PendingHelloPrompt(ctx))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn availability_check_works_on_macos() {
            let avail = check_availability_blocking();
            assert!(matches!(avail, HelloAvailability::Available | HelloAvailability::Unavailable));
        }
    }
}

pub use imp::{PendingHelloPrompt, check_availability_blocking, request_verification_for_window};
