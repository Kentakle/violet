//! Усилитель звука (Sound Booster): независимая регулировка и усиление громкости
//! для каждой вкладки отдельно (от 0% до 600%).
//!
//! Как работает движок:
//! - В каждую вкладку и все её `<iframe>` регистрируется лёгкий init-скрипт (`SOUND_BOOSTER_INIT_SCRIPT`),
//!   который при громкости 100% (по умолчанию) вообще не создаёт `AudioContext` и не вмешивается
//!   в воспроизведение (нулевой оверхед).
//! - При изменении громкости вкладки (0%–600%):
//!   - для безопасных медиаэлементов (`blob:`/MSE на YouTube/Twitch/VK, `srcObject`/WebRTC,
//!     same-origin и CORS-источников) подключает Web Audio `MediaElementAudioSourceNode → GainNode`
//!     с плавной линейной рампой (`setTargetAtTime`, без щелчков) и мягким пик-лимитером
//!     `DynamicsCompressorNode` при усилении выше 100%, чтобы громкий звук оставался чистым;
//!   - для кросс-доменных `<audio>`/`<video>` без CORS безопасно масштабирует `volume` (0%–100%),
//!     никогда не «заглушая» поток из-за CORS-ограничений Web Audio;
//!   - перехватывает также Web Audio API (`AudioNode.prototype.connect` к `AudioDestinationNode`)
//!     и отвязанные `new Audio()`, не добавленные в DOM;
//!   - синхронизирует уровень громкости во все вложенные `<iframe>` через `postMessage`.
//! - На Windows (WebView2) дополнительно отслеживает системный статус воспроизведения звука
//!   вкладки через `ICoreWebView2_8::add_IsDocumentPlayingAudioChanged`;
//!   на macOS (WKWebView) — через лёгкий наблюдатель событий `play`/`pause`/`ended` по IPC.

use wry::WebView;

use crate::theme::{self, Rgba};

/// Минимальная громкость вкладки (полная тишина).
pub const VOLUME_MIN: u32 = 0;
/// Стандартная громкость вкладки без усиления.
pub const VOLUME_DEFAULT: u32 = 100;
/// Максимальное усиление громкости вкладки (6×).
pub const VOLUME_MAX: u32 = 600;
/// Доля ширины дорожки ползунка, соответствующая 100% (0–100% слева, 100–600% справа).
pub const NORMAL_MARK_POS: f32 = 0.35;

pub const ICON_VOL_HIGH: &str = "\u{E767}";
pub const ICON_VOL_LOW: &str = "\u{E993}";
pub const ICON_VOL_MUTE: &str = "\u{E74F}";

const BOOST_WARN: Rgba = [0.97, 0.68, 0.34, 1.0];
const ERR_RED: Rgba = [0.96, 0.42, 0.48, 1.0];

/// Иконка динамика Segoe Fluent Icons для текущего уровня громкости.
pub const fn volume_icon_glyph(vol: u32, site_muted: bool) -> &'static str {
    if site_muted || vol == 0 {
        ICON_VOL_MUTE
    } else if vol <= 50 {
        ICON_VOL_LOW
    } else {
        ICON_VOL_HIGH
    }
}

/// Акцентный цвет индикатора громкости (красный при муте, фиолетовый до 300%, янтарный выше 300%).
pub const fn volume_accent_color(vol: u32, site_muted: bool) -> Rgba {
    if site_muted || vol == 0 {
        ERR_RED
    } else if vol > 300 {
        BOOST_WARN
    } else {
        theme::ACCENT
    }
}

/// Ограничивает процент громкости допустимым диапазоном `0..=600`.
pub const fn clamp_volume(vol: u32) -> u32 {
    if vol > VOLUME_MAX { VOLUME_MAX } else { vol }
}

/// Переводит процент громкости (`0..=600`) в нормализованную позицию ползунка (`0.0..=1.0`).
/// Левая часть дорожки (`0.0..=0.35`) отдана диапазону `0%..=100%` для точной регулировки тишины,
/// правая (`0.35..=1.0`) — усилению `100%..=600%`.
pub fn volume_to_slider(vol: u32) -> f32 {
    let v = clamp_volume(vol);
    if v <= VOLUME_DEFAULT {
        (v as f32 / VOLUME_DEFAULT as f32) * NORMAL_MARK_POS
    } else {
        let boost = (v - VOLUME_DEFAULT) as f32 / (VOLUME_MAX - VOLUME_DEFAULT) as f32;
        NORMAL_MARK_POS + boost * (1.0 - NORMAL_MARK_POS)
    }
}

/// Переводит позицию ползунка (`0.0..=1.0`) в процент громкости (`0..=600`).
/// Если `snap_100 == true`, область вблизи отметки `100%` мягко примагничивается ровно к `100%`.
pub fn slider_to_volume(t: f32, snap_100: bool) -> u32 {
    let t = t.clamp(0.0, 1.0);
    if snap_100 && (t - NORMAL_MARK_POS).abs() <= 0.012 {
        return VOLUME_DEFAULT;
    }
    let raw = if t <= NORMAL_MARK_POS {
        let frac = t / NORMAL_MARK_POS;
        (frac * VOLUME_DEFAULT as f32).round() as u32
    } else {
        let frac = (t - NORMAL_MARK_POS) / (1.0 - NORMAL_MARK_POS);
        let steps = (VOLUME_MAX - VOLUME_DEFAULT) / 5;
        let stepped = (frac * steps as f32).round() as u32 * 5;
        (VOLUME_DEFAULT + stepped).min(VOLUME_MAX)
    };
    raw.min(VOLUME_MAX)
}

/// Изменяет громкость на шаг `delta` (может быть отрицательным), оставаясь в `0..=600`.
pub fn step_volume(current: u32, delta: i32) -> u32 {
    let cur = clamp_volume(current) as i32;
    (cur + delta).clamp(VOLUME_MIN as i32, VOLUME_MAX as i32) as u32
}

/// Форматирует громкость для компактных бейджей и заголовков (`"100%"`, `"250%"`).
pub fn format_volume(vol: u32) -> String {
    format!("{}%", clamp_volume(vol))
}

/// Init-скрипт усилителя звука, выполняемый до скриптов страницы во всех фреймах.
pub const SOUND_BOOSTER_INIT_SCRIPT: &str = r#"(function(){
if (window.__violetSoundInstalled) return;
window.__violetSoundInstalled = true;

var state = {
  vol: 100,
  ctx: null,
  nodes: new WeakMap(),
  fallback: new WeakSet(),
  logicalVol: new WeakMap(),
  tracked: [],
  trackedSet: new WeakSet(),
  audioCtxs: [],
  audioCtxSet: new WeakSet(),
  obs: null,
  internalConnect: false,
  playingReported: false,
  playCheckTimer: 0
};

var nativeVolDesc = null;
try {
  nativeVolDesc = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, 'volume');
} catch (_) {}

function getNativeVol(el) {
  try {
    return nativeVolDesc && nativeVolDesc.get ? nativeVolDesc.get.call(el) : el.volume;
  } catch (_) {
    return 1;
  }
}

function setNativeVol(el, v) {
  var clamped = Math.max(0, Math.min(1, isFinite(v) ? v : 1));
  try {
    if (nativeVolDesc && nativeVolDesc.set) nativeVolDesc.set.call(el, clamped);
    else el.volume = clamped;
  } catch (_) {}
}

if (nativeVolDesc && nativeVolDesc.get && nativeVolDesc.set && nativeVolDesc.configurable) {
  try {
    Object.defineProperty(HTMLMediaElement.prototype, 'volume', {
      configurable: true,
      enumerable: true,
      get: function() {
        if (state.fallback.has(this) && state.logicalVol.has(this)) {
          return state.logicalVol.get(this);
        }
        return nativeVolDesc.get.call(this);
      },
      set: function(v) {
        var num = Math.max(0, Math.min(1, Number(v)));
        if (!isFinite(num)) return;
        if (state.fallback.has(this)) {
          state.logicalVol.set(this, num);
          var scale = Math.min(1, state.vol / 100);
          nativeVolDesc.set.call(this, Math.max(0, Math.min(1, num * scale)));
        } else {
          nativeVolDesc.set.call(this, num);
        }
      }
    });
  } catch (_) {}
}

function hasMediaSource(el) {
  try {
    return !!(el.srcObject || el.currentSrc || el.src || el.readyState > 0);
  } catch (_) {
    return false;
  }
}

function canUseWebAudio(el) {
  try {
    if (el.srcObject) return true;
    var src = el.currentSrc || el.src || '';
    if (!src) return false;
    if (/^(blob:|data:|mediastream:|file:)/i.test(src)) return true;
    if (el.crossOrigin) return true;
    var u = new URL(src, location.href);
    return u.origin === location.origin;
  } catch (_) {
    return false;
  }
}

function ensureCtx() {
  if (state.ctx) return state.ctx;
  var AC = window.AudioContext || window.webkitAudioContext;
  if (!AC) return null;
  try {
    state.ctx = new AC();
  } catch (_) {
    return null;
  }
  return state.ctx;
}

function resumeCtx(ctx) {
  if (!ctx) return;
  try {
    if (ctx.state === 'suspended' && typeof ctx.resume === 'function') {
      ctx.resume().catch(function(){});
    }
  } catch (_) {}
}

function makeLimiter(ctx) {
  var comp = ctx.createDynamicsCompressor();
  try {
    comp.threshold.value = -2;
    comp.knee.value = 6;
    comp.ratio.value = 12;
    comp.attack.value = 0.003;
    comp.release.value = 0.15;
  } catch (_) {}
  return comp;
}

function setNodeGain(entry, ctx, gainVal, needBoost) {
  try {
    var g = entry.gain.gain;
    if (typeof g.setTargetAtTime === 'function') {
      g.setTargetAtTime(gainVal, ctx.currentTime, 0.015);
    } else {
      g.value = gainVal;
    }
  } catch (_) {}
  if (entry.boosted !== needBoost) {
    entry.boosted = needBoost;
    var prev = state.internalConnect;
    state.internalConnect = true;
    try {
      entry.gain.disconnect();
      if (needBoost) {
        entry.gain.connect(entry.comp);
        entry.comp.connect(ctx.destination);
      } else {
        try { entry.comp.disconnect(); } catch (_) {}
        entry.gain.connect(ctx.destination);
      }
    } catch (_) {
      try { entry.gain.connect(ctx.destination); } catch (_) {}
    } finally {
      state.internalConnect = prev;
    }
  }
}

function trackMedia(el) {
  if (!el || state.trackedSet.has(el)) return;
  state.trackedSet.add(el);
  if (typeof WeakRef === 'function') {
    state.tracked.push(new WeakRef(el));
  } else {
    state.tracked.push(el);
  }
}

function applyToMedia(el) {
  if (!el) return;
  trackMedia(el);
  var vol = state.vol;
  var gainVal = vol / 100;
  var needBoost = vol > 100;

  var entry = state.nodes.get(el);
  if (entry) {
    resumeCtx(state.ctx);
    setNodeGain(entry, state.ctx, gainVal, needBoost);
    return;
  }

  if (state.fallback.has(el)) {
    var base = state.logicalVol.has(el) ? state.logicalVol.get(el) : getNativeVol(el);
    state.logicalVol.set(el, base);
    setNativeVol(el, base * Math.min(1, gainVal));
    return;
  }

  if (vol === 100) return;
  if (!hasMediaSource(el)) return;

  if (canUseWebAudio(el)) {
    var ctx = ensureCtx();
    if (ctx) {
      var prev = state.internalConnect;
      state.internalConnect = true;
      try {
        var src = ctx.createMediaElementSource(el);
        var gain = ctx.createGain();
        var comp = makeLimiter(ctx);
        gain.gain.value = gainVal;
        src.connect(gain);
        if (needBoost) {
          gain.connect(comp);
          comp.connect(ctx.destination);
        } else {
          gain.connect(ctx.destination);
        }
        entry = { src: src, gain: gain, comp: comp, boosted: needBoost };
        state.nodes.set(el, entry);
        resumeCtx(ctx);
        return;
      } catch (_) {
      } finally {
        state.internalConnect = prev;
      }
    }
  }

  // Безопасный откат для кросс-доменных элементов без CORS
  state.fallback.add(el);
  var curVol = getNativeVol(el);
  state.logicalVol.set(el, curVol);
  setNativeVol(el, curVol * Math.min(1, gainVal));
}

function scanRoot(root) {
  if (!root || !root.querySelectorAll) return;
  try {
    var list = root.querySelectorAll('audio,video');
    for (var i = 0; i < list.length; i++) {
      applyToMedia(list[i]);
    }
    var all = root.querySelectorAll('*');
    for (var j = 0; j < all.length; j++) {
      if (all[j].shadowRoot) scanRoot(all[j].shadowRoot);
    }
  } catch (_) {}
}

function getOrCreateMaster(ctx) {
  if (ctx.__violetMaster) return ctx.__violetMaster;
  var prev = state.internalConnect;
  state.internalConnect = true;
  try {
    var gain = ctx.createGain();
    var comp = makeLimiter(ctx);
    var gainVal = state.vol / 100;
    var needBoost = state.vol > 100;
    gain.gain.value = gainVal;
    if (needBoost) {
      gain.connect(comp);
      comp.connect(ctx.destination);
    } else {
      gain.connect(ctx.destination);
    }
    var master = { gain: gain, comp: comp, boosted: needBoost };
    ctx.__violetMaster = master;
    if (!state.audioCtxSet.has(ctx)) {
      state.audioCtxSet.add(ctx);
      if (typeof WeakRef === 'function') state.audioCtxs.push(new WeakRef(ctx));
      else state.audioCtxs.push(ctx);
    }
    return master;
  } catch (_) {
    return null;
  } finally {
    state.internalConnect = prev;
  }
}

function isLiveDestination(dest) {
  if (!dest || typeof AudioDestinationNode === 'undefined') return false;
  if (!(dest instanceof AudioDestinationNode)) return false;
  var ctx = dest.context;
  if (!ctx) return false;
  if (ctx === state.ctx) return false;
  if (typeof OfflineAudioContext !== 'undefined' && ctx instanceof OfflineAudioContext) return false;
  return true;
}

if (typeof AudioNode !== 'undefined' && AudioNode.prototype) {
  var origConnect = AudioNode.prototype.connect;
  var origDisconnect = AudioNode.prototype.disconnect;
  if (typeof origConnect === 'function') {
    AudioNode.prototype.connect = function(dest) {
      if (!state.internalConnect && isLiveDestination(dest)) {
        var master = getOrCreateMaster(dest.context);
        if (master && this !== master.gain && this !== master.comp) {
          var args = Array.prototype.slice.call(arguments);
          args[0] = master.gain;
          var prev = state.internalConnect;
          state.internalConnect = true;
          try {
            return origConnect.apply(this, args);
          } finally {
            state.internalConnect = prev;
          }
        }
      }
      return origConnect.apply(this, arguments);
    };
  }
  if (typeof origDisconnect === 'function') {
    AudioNode.prototype.disconnect = function(dest) {
      if (!state.internalConnect && isLiveDestination(dest) && dest.context.__violetMaster) {
        var args = Array.prototype.slice.call(arguments);
        args[0] = dest.context.__violetMaster.gain;
        var prev = state.internalConnect;
        state.internalConnect = true;
        try {
          return origDisconnect.apply(this, args);
        } catch (_) {
          return origDisconnect.apply(this, arguments);
        } finally {
          state.internalConnect = prev;
        }
      }
      return origDisconnect.apply(this, arguments);
    };
  }
}

var origPlay = HTMLMediaElement.prototype && HTMLMediaElement.prototype.play;
if (typeof origPlay === 'function') {
  HTMLMediaElement.prototype.play = function() {
    trackMedia(this);
    if (state.vol !== 100) applyToMedia(this);
    else if (state.nodes.has(this)) resumeCtx(state.ctx);
    schedulePlayCheck();
    return origPlay.apply(this, arguments);
  };
}

function ensureObserver() {
  if (state.obs || typeof MutationObserver === 'undefined') return;
  var target = document.documentElement || document;
  if (!target) return;
  try {
    state.obs = new MutationObserver(function(muts) {
      if (state.vol === 100) return;
      for (var i = 0; i < muts.length; i++) {
        var added = muts[i].addedNodes;
        for (var j = 0; j < added.length; j++) {
          var n = added[j];
          if (!n || n.nodeType !== 1) continue;
          if (n.tagName === 'AUDIO' || n.tagName === 'VIDEO') {
            applyToMedia(n);
          } else if (n.querySelectorAll) {
            var list = n.querySelectorAll('audio,video');
            for (var k = 0; k < list.length; k++) applyToMedia(list[k]);
          }
        }
      }
    });
    state.obs.observe(target, { childList: true, subtree: true });
  } catch (_) {}
}

function broadcastFrames(pct) {
  try {
    for (var i = 0; i < window.frames.length; i++) {
      try {
        window.frames[i].postMessage({ __violetVol: pct }, '*');
      } catch (_) {}
    }
  } catch (_) {}
}

function applyAll(pct) {
  var clamped = Math.max(0, Math.min(600, Math.round(Number(pct))));
  if (!isFinite(clamped)) clamped = 100;
  state.vol = clamped;
  var gainVal = clamped / 100;
  var needBoost = clamped > 100;

  if (clamped !== 100) {
    ensureObserver();
    scanRoot(document);
  }

  var alive = [];
  for (var i = 0; i < state.tracked.length; i++) {
    var item = state.tracked[i];
    var el = (typeof WeakRef === 'function' && item instanceof WeakRef) ? item.deref() : item;
    if (el) {
      alive.push(item);
      applyToMedia(el);
    }
  }
  state.tracked = alive;

  var aliveCtx = [];
  for (var c = 0; c < state.audioCtxs.length; c++) {
    var cItem = state.audioCtxs[c];
    var ctx = (typeof WeakRef === 'function' && cItem instanceof WeakRef) ? cItem.deref() : cItem;
    if (ctx && ctx.__violetMaster) {
      aliveCtx.push(cItem);
      setNodeGain(ctx.__violetMaster, ctx, gainVal, needBoost);
    }
  }
  state.audioCtxs = aliveCtx;

  if (state.ctx) resumeCtx(state.ctx);
  broadcastFrames(clamped);
}

window.__violetSetTabVolume = function(pct) {
  applyAll(pct);
};

function isAnyPlaying() {
  var check = function(el) {
    try {
      return el && !el.paused && !el.ended && !el.muted && el.readyState >= 2;
    } catch (_) {
      return false;
    }
  };
  try {
    var list = document.querySelectorAll('audio,video');
    for (var i = 0; i < list.length; i++) {
      if (check(list[i])) return true;
    }
  } catch (_) {}
  for (var j = 0; j < state.tracked.length; j++) {
    var item = state.tracked[j];
    var el = (typeof WeakRef === 'function' && item instanceof WeakRef) ? item.deref() : item;
    if (check(el)) return true;
  }
  return false;
}

function schedulePlayCheck() {
  if (!(window.ipc && typeof window.ipc.postMessage === 'function')) return;
  if (window !== window.top) return;
  if (state.playCheckTimer) return;
  state.playCheckTimer = setTimeout(function() {
    state.playCheckTimer = 0;
    var playing = isAnyPlaying();
    if (playing !== state.playingReported) {
      state.playingReported = playing;
      try {
        window.ipc.postMessage('VIOLET_TAB_AUDIO|' + (playing ? '1' : '0'));
      } catch (_) {}
    }
  }, 120);
}

var onMediaEvt = function(ev) {
  var t = ev && ev.target;
  if (t && (t.tagName === 'AUDIO' || t.tagName === 'VIDEO')) {
    trackMedia(t);
    if (state.vol !== 100) applyToMedia(t);
    else if (state.nodes.has(t)) resumeCtx(state.ctx);
    schedulePlayCheck();
  }
};

['play', 'playing', 'loadedmetadata', 'pause', 'ended', 'emptied'].forEach(function(evt) {
  document.addEventListener(evt, onMediaEvt, true);
});

var onGesture = function() {
  if (state.ctx) resumeCtx(state.ctx);
};
document.addEventListener('pointerdown', onGesture, true);
document.addEventListener('keydown', onGesture, true);

window.addEventListener('message', function(ev) {
  var d = ev && ev.data;
  if (!d || typeof d !== 'object') return;
  if (typeof d.__violetVol === 'number') {
    applyAll(d.__violetVol);
  } else if (d.__violetVolReq === 1 && ev.source && typeof ev.source.postMessage === 'function') {
    if (state.vol !== 100) {
      try { ev.source.postMessage({ __violetVol: state.vol }, '*'); } catch (_) {}
    }
  }
});

if (window !== window.top) {
  try { window.parent.postMessage({ __violetVolReq: 1 }, '*'); } catch (_) {}
}
})();"#;

/// Гарантирует, что скрипт усилителя звука загружен в текущем документе вкладки
/// (страховка на случай, если документ успел загрузиться до асинхронного `AddScriptToExecuteOnDocumentCreated`).
pub fn ensure_script_injected(webview: &WebView) {
    let _ = webview.evaluate_script(SOUND_BOOSTER_INIT_SCRIPT);
}

/// Применяет уровень громкости вкладки (`0..=600%`) к уже загруженному документу и его фреймам.
pub fn apply_tab_volume(webview: &WebView, volume_pct: u32) {
    let pct = clamp_volume(volume_pct);
    let js = format!("window.__violetSetTabVolume&&window.__violetSetTabVolume({pct});");
    let _ = webview.evaluate_script(&js);
}

/// Регистрирует init-скрипт усилителя звука в WebView2 (на macOS скрипт добавляется через `WebViewBuilder`).
pub fn register_init_script(webview: &WebView) {
    backend::register_init_script(webview);
}

/// Подписывается на системное событие воспроизведения звука во вкладке (Windows WebView2).
pub fn hook_audio_playing<F>(webview: &WebView, on_change: F)
where
    F: Fn(bool) + 'static,
{
    backend::hook_audio_playing(webview, on_change);
}

#[cfg(target_os = "windows")]
mod backend {
    use super::*;
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_8;
    use webview2_com::{
        AddScriptToExecuteOnDocumentCreatedCompletedHandler,
        IsDocumentPlayingAudioChangedEventHandler,
    };
    use windows_core::{BOOL, HSTRING, Interface};
    use wry::WebViewExtWindows;

    pub fn register_init_script(webview: &WebView) {
        let js = HSTRING::from(SOUND_BOOSTER_INIT_SCRIPT);
        let noop = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| Ok(())));
        unsafe {
            let _ = webview.webview().AddScriptToExecuteOnDocumentCreated(&js, &noop);
        }
    }

    pub fn hook_audio_playing<F>(webview: &WebView, on_change: F)
    where
        F: Fn(bool) + 'static,
    {
        let Ok(wv8) = webview.webview().cast::<ICoreWebView2_8>() else {
            return;
        };
        let handler = IsDocumentPlayingAudioChangedEventHandler::create(Box::new(move |sender, _| {
            if let Some(wv) = sender
                && let Ok(wv8) = wv.cast::<ICoreWebView2_8>()
            {
                let mut playing = BOOL(0);
                unsafe {
                    if wv8.IsDocumentPlayingAudio(&mut playing).is_ok() {
                        on_change(playing.as_bool());
                    }
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        unsafe {
            let _ = wv8.add_IsDocumentPlayingAudioChanged(&handler, &mut token);
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod backend {
    use super::*;

    pub fn register_init_script(_webview: &WebView) {}

    pub fn hook_audio_playing<F>(_webview: &WebView, _on_change: F)
    where
        F: Fn(bool) + 'static,
    {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_mapping_is_monotonic_and_snaps_near_100() {
        assert!((volume_to_slider(0) - 0.0).abs() < 1e-6);
        assert!((volume_to_slider(100) - NORMAL_MARK_POS).abs() < 1e-6);
        assert!((volume_to_slider(600) - 1.0).abs() < 1e-6);

        let mut prev = -1.0f32;
        for v in (0..=VOLUME_MAX).step_by(5) {
            let s = volume_to_slider(v);
            assert!(s > prev, "volume_to_slider must be strictly increasing at {v}");
            prev = s;
        }

        assert_eq!(slider_to_volume(0.0, true), 0);
        assert_eq!(slider_to_volume(NORMAL_MARK_POS, true), 100);
        assert_eq!(slider_to_volume(NORMAL_MARK_POS - 0.006, true), 100);
        assert_eq!(slider_to_volume(NORMAL_MARK_POS + 0.004, true), 100);
        assert_eq!(slider_to_volume(1.0, true), 600);

        for preset in [0u32, 50, 100, 200, 400, 600] {
            let pos = volume_to_slider(preset);
            assert_eq!(slider_to_volume(pos, false), preset);
        }
    }

    #[test]
    fn step_and_clamp_stay_within_bounds() {
        assert_eq!(clamp_volume(999), VOLUME_MAX);
        assert_eq!(step_volume(0, -10), 0);
        assert_eq!(step_volume(100, 5), 105);
        assert_eq!(step_volume(598, 10), 600);
        assert_eq!(format_volume(250), "250%");
    }

    #[test]
    fn init_script_contains_entry_point_and_cors_guard() {
        assert!(SOUND_BOOSTER_INIT_SCRIPT.contains("__violetSetTabVolume"));
        assert!(SOUND_BOOSTER_INIT_SCRIPT.contains("canUseWebAudio"));
        assert!(SOUND_BOOSTER_INIT_SCRIPT.contains("createDynamicsCompressor"));
        assert!(SOUND_BOOSTER_INIT_SCRIPT.contains("VIOLET_TAB_AUDIO|"));
    }
}
