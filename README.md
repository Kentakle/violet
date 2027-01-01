# Violet

Лёгкий браузер с интерфейсом на Rust + GPU (`wgpu` / `glyphon`) и системным веб-движком — единая кодовая база и синхронизированные релизы для **Windows** и **macOS**.

## Версии и синхронизация обновлений

Обе платформы собираются из одного репозитория и публикуются одновременно в каждом [GitHub Release](https://github.com/Kentakle/violet/releases) под единым тегом `vX.Y.Z`:

| Платформа | Архитектура | Рендер / Движок | Файлы релиза |
|---|---|---|---|
| **Windows** | x86_64 | DirectX 12 + WebView2 | `violet.exe` |
| **macOS** | Universal (Apple Silicon + Intel) | Apple Metal + WKWebView | `Violet-macos-universal.dmg`, `Violet-macos-universal.zip` |
| **Контрольные суммы** | — | SHA-256 | `SHA256SUMS.txt` |

Встроенная система обновлений (`Параметры → О браузере`) автоматически проверяет последний релиз на GitHub, проверяет SHA-256 и обновляет установленную версию на обеих ОС:
- на **Windows** — обновляет `violet.exe`;
- на **macOS** — скачивает `Violet-macos-universal.zip`, проверяет Mach-O и обновляет `Violet.app`.

## Установка

### Windows
1. Скачайте `violet.exe` со страницы [Releases](https://github.com/Kentakle/violet/releases/latest).
2. Запустите `violet.exe` (требуется установленный системный Microsoft Edge WebView2 Runtime — встроен в Windows 10/11).

### macOS
1. Скачайте `Violet-macos-universal.dmg` (или `Violet-macos-universal.zip`) со страницы [Releases](https://github.com/Kentakle/violet/releases/latest).
2. Откройте `.dmg` и перетащите `Violet.app` в папку **Applications**.
3. Так как сборка подписана ad-hoc (без платного сертификата Apple Developer ID), при первом запуске откройте `Violet.app` через **ПКМ → Открыть** либо снимите карантин в Терминале:
   ```bash
   xattr -dr com.apple.quarantine /Applications/Violet.app
   ```

## Сборка из исходников

```bash
# Тесты
cargo test --locked

# Релиз для текущей платформы (Windows или macOS)
cargo build --release --locked
```

> Примечание: поддержка Chrome/Edge-расширений (`.crx`) доступна в версии для Windows (WebView2); на macOS используется системный движок Apple `WKWebView`, а для защиты хранилища паролей задействуются **Touch ID / пароль macOS** и **Связка ключей (Keychain)** в том же формате `VLT1`, что и на Windows.
