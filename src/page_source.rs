//! Просмотр исходного кода страницы, DOM-дерева, всех HTML-атрибутов, мета-тегов,
//! HTTP-заголовков и ресурсов в тёмном интерфейсе Violet, а также управление Chromium DevTools.
//!
//! Безопасность:
//! - Шаблон `source_viewer.html` никогда не интерполирует недоверенный HTML-код сайта.
//! - Снимок страницы доставляется во вкладку просмотрщика через `ICoreWebView2::PostWebMessageAsString`
//!   с проверкой сеансового токена IPC, а в UI все данные выводятся через экранирование / `textContent`.
//! - Значения полей `<input type="password">` никогда не извлекаются из DOM.

#[cfg(target_os = "windows")]
use std::ffi::c_void;
#[cfg(target_os = "windows")]
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

#[cfg(target_os = "windows")]
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_DECOMPRESSION_FLAG_DEFLATE,
    WINHTTP_DECOMPRESSION_FLAG_GZIP, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DECOMPRESSION,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_RAW_HEADERS_CRLF, WINHTTP_QUERY_STATUS_CODE,
    WINHTTP_QUERY_STATUS_TEXT, WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
#[cfg(target_os = "windows")]
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
#[cfg(target_os = "windows")]
use windows::Win32::UI::Shell::{
    FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FileSaveDialog, IFileSaveDialog,
    SIGDN_FILESYSPATH,
};
#[cfg(target_os = "windows")]
use windows_core::{HSTRING, PCWSTR};
use wry::WebView;
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

use crate::browser;
use crate::i18n::{self, Lang};
use crate::passwords::json_quote;

const SOURCE_VIEWER_TEMPLATE: &str = include_str!("source_viewer.html");

pub const VIEW_SOURCE_PREFIX: &str = "view-source:";
pub const HOME_VIRTUAL_URL: &str = "violet://home";

/// Максимальный размер скачиваемого HTML для прямого `view-source:` (4 МиБ).
const MAX_FETCH_BYTES: usize = 4 * 1024 * 1024;
const FETCH_TIMEOUT_MS: i32 = 10_000;

/// Проверяет, начинается ли адрес с префикса `view-source:` (без учёта регистра).
pub fn is_view_source_url(url: &str) -> bool {
    let s = url.trim();
    s.len() >= VIEW_SOURCE_PREFIX.len()
        && s.as_bytes()[..VIEW_SOURCE_PREFIX.len()].eq_ignore_ascii_case(VIEW_SOURCE_PREFIX.as_bytes())
}

/// Убирает префикс `view-source:` (если он есть) и возвращает внутренний URL.
pub fn strip_view_source_prefix(url: &str) -> Option<&str> {
    let s = url.trim();
    if is_view_source_url(s) {
        Some(s[VIEW_SOURCE_PREFIX.len()..].trim())
    } else {
        None
    }
}

/// Формирует канонический отображаемый адрес `view-source:<target>` для адресной строки.
pub fn make_view_source_url(target_url: &str) -> String {
    let mut inner = target_url.trim();
    while let Some(stripped) = strip_view_source_prefix(inner) {
        inner = stripped;
    }
    if inner.is_empty() || browser::is_home(inner) {
        format!("{VIEW_SOURCE_PREFIX}{HOME_VIRTUAL_URL}")
    } else {
        format!("{VIEW_SOURCE_PREFIX}{inner}")
    }
}

/// Нормализует ввод вида `view-source:...` из адресной строки.
/// Примеры:
/// - `view-source:example.com` → `Some("view-source:https://example.com")`
/// - `view-source:localhost:3000` → `Some("view-source:http://localhost:3000")`
/// - `view-source:https://example.com` → `Some("view-source:https://example.com")`
/// - `view-source:violet://home` → `Some("view-source:violet://home")`
pub fn normalize_view_source_input(input: &str) -> Option<String> {
    let inner = strip_view_source_prefix(input)?;
    if inner.is_empty() {
        return None;
    }
    if inner.eq_ignore_ascii_case(HOME_VIRTUAL_URL) || browser::is_home(inner) {
        return Some(format!("{VIEW_SOURCE_PREFIX}{HOME_VIRTUAL_URL}"));
    }
    if inner.contains("://") {
        return Some(format!("{VIEW_SOURCE_PREFIX}{inner}"));
    }
    let lower = inner.to_ascii_lowercase();
    if lower.starts_with("localhost") && (lower.len() == 9 || matches!(lower.as_bytes()[9], b':' | b'/')) {
        return Some(format!("{VIEW_SOURCE_PREFIX}http://{inner}"));
    }
    if !inner.contains(' ') && inner.contains('.') && !inner.starts_with('.') && !inner.ends_with('.') {
        return Some(format!("{VIEW_SOURCE_PREFIX}https://{inner}"));
    }
    None
}

/// Поддерживает ли адрес открытие в системном Chromium `view-source:`.
pub fn supports_native_view_source(target_url: &str) -> bool {
    let lower = target_url.trim().to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("file://")
}

/// Заголовок вкладки просмотрщика кода (`Код: GitHub` / `Source: GitHub`).
pub fn tab_title_for(target_url: &str, page_title: Option<&str>, lang: Lang) -> String {
    let prefix = lang.pick("Код", "Source");
    let target = target_url.trim();
    if target.is_empty() || target.eq_ignore_ascii_case(HOME_VIRTUAL_URL) || browser::is_home(target) {
        return format!("{prefix}: {}", i18n::tab_home(lang));
    }
    let label = page_title
        .map(str::trim)
        .filter(|t| {
            !t.is_empty()
                && !t.eq_ignore_ascii_case("about:blank")
                && !Lang::ALL.iter().any(|&l| *t == i18n::tab_loading(l))
        })
        .unwrap_or_else(|| browser::display_url(target));
    let clean: String = label.chars().take(48).collect();
    if clean.is_empty() {
        lang.pick("Код страницы", "Page source").to_string()
    } else {
        format!("{prefix}: {clean}")
    }
}

/// Безопасное имя файла по умолчанию для «Сохранить .html».
pub fn suggested_save_filename(target_url: &str) -> String {
    let target = target_url.trim();
    if target.is_empty() || target.eq_ignore_ascii_case(HOME_VIRTUAL_URL) || browser::is_home(target) {
        return "violet-home.html".to_string();
    }
    let without_scheme = target
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(target);
    let host_or_path = without_scheme.split(['/', '?', '#']).next().unwrap_or("page");
    let no_port = host_or_path
        .rsplit('@')
        .next()
        .unwrap_or(host_or_path)
        .split(':')
        .next()
        .unwrap_or("page");
    let host = no_port.strip_prefix("www.").unwrap_or(no_port);
    let mut safe: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    while safe.starts_with(['.', '_', '-']) {
        safe.remove(0);
    }
    while safe.ends_with(['.', '_', '-', ' ']) {
        safe.pop();
    }
    if safe.is_empty() {
        safe = "page".to_string();
    }
    if !safe.to_ascii_lowercase().ends_with(".html") && !safe.to_ascii_lowercase().ends_with(".htm") {
        safe.push_str(".html");
    }
    safe
}

/// Открывает окно инструментов разработчика (WebView2 DevTools на Windows / Web Inspector на macOS).
pub fn open_devtools(webview: &WebView) {
    #[cfg(target_os = "windows")]
    unsafe {
        let _ = webview.webview().OpenDevToolsWindow();
    }
    #[cfg(not(target_os = "windows"))]
    {
        webview.open_devtools();
    }
}

/// Отправляет JSON-сообщение во вкладку просмотрщика.
pub fn post_message_json(webview: &WebView, json: &str) {
    #[cfg(target_os = "windows")]
    {
        let msg = HSTRING::from(json);
        unsafe {
            let _ = webview.webview().PostWebMessageAsString(&msg);
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let js = format!(
            "if(window.chrome&&window.chrome.webview&&window.chrome.webview._dispatchFromHost){{window.chrome.webview._dispatchFromHost({});}}",
            json_quote(json)
        );
        let _ = webview.evaluate_script(&js);
    }
}

/// Рендерит HTML-оболочку просмотрщика (только доверенные метаданные, без вставки кода сайта).
pub fn render_viewer_html(
    lang: Lang,
    token: &str,
    target_url: &str,
    display_url: &str,
    can_devtools: bool,
    can_native_view_source: bool,
) -> String {
    let title = tab_title_for(target_url, None, lang);
    let boot = format!(
        "{{\"lang\":{},\"token\":{},\"targetUrl\":{},\"displayUrl\":{},\"canDevTools\":{},\"canNativeViewSource\":{}}}",
        json_quote(lang.key()),
        json_quote(token),
        json_quote(target_url),
        json_quote(display_url),
        if can_devtools { "true" } else { "false" },
        if can_native_view_source { "true" } else { "false" },
    );
    SOURCE_VIEWER_TEMPLATE
        .replace("{{LANG}}", lang.key())
        .replace("{{TITLE}}", &escape_html_text(&title))
        .replace("{{BOOT_CONFIG}}", &boot)
}

fn escape_html_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Собирает JS-скрипт, выполняемый на инспектируемой вкладке для снятия полного снимка:
/// исходного HTML (через кэшированный `fetch` с cookie вкладки), живого DOM, дерева элементов
/// со всеми атрибутами и вычисленными стилями, индекса всех атрибутов, мета-тегов, ссылок и ресурсов.
pub fn build_snapshot_script(token: &str, req_id: u64, url_override: Option<&str>) -> String {
    let tok_js = json_quote(token);
    let override_js = match url_override {
        Some(u) => json_quote(u),
        None => "null".to_string(),
    };
    format!(
        r#"(function(TOKEN, REQ_ID, URL_OVERRIDE) {{
  if (!window.chrome || !window.chrome.webview) return;
  const MAX_HTML = 3500000;
  const MAX_DOM_NODES = 3000;
  const MAX_STYLE_NODES = 1500;
  const MAX_ATTR_SCAN_ELS = 15000;
  const MAX_ATTR_ENTRIES = 5000;
  const MAX_LINKS = 1000;
  const MAX_MEDIA = 500;
  const MAX_SCRIPTS = 400;
  const MAX_STYLES = 300;
  const MAX_FORMS = 100;
  const SKIP_STYLE_TAGS = new Set(['head','meta','link','script','style','title','base','noscript','template','br','wbr']);

  function clipStr(s, max) {{
    if (typeof s !== 'string') return '';
    return s.length > max ? s.slice(0, max) : s;
  }}

  function serializeDoctype() {{
    const dt = document.doctype;
    if (!dt) return '';
    let s = '<!DOCTYPE ' + dt.name;
    if (dt.publicId) s += ' PUBLIC "' + dt.publicId + '"';
    if (dt.systemId) s += (dt.publicId ? ' "' : ' SYSTEM "') + dt.systemId + '"';
    return s + '>';
  }}

  function attrKind(name) {{
    const n = name.toLowerCase();
    if (n === 'id' || n === 'class' || n === 'name' || n === 'role' || n === 'slot' || n === 'part' || n === 'style') return 'core';
    if (n.startsWith('data-')) return 'data';
    if (n.startsWith('aria-')) return 'aria';
    if (n.startsWith('on')) return 'event';
    if (n === 'href' || n === 'src' || n === 'srcset' || n === 'action' || n === 'poster' || n === 'cite' || n === 'formaction' || n === 'xlink:href') return 'link';
    return 'other';
  }}

  function readAttrs(el, maskPasswordValue) {{
    const out = [];
    if (!el || !el.attributes) return out;
    const isPass = maskPasswordValue && el.tagName && el.tagName.toLowerCase() === 'input'
      && String(el.getAttribute('type') || '').toLowerCase() === 'password';
    for (let i = 0; i < el.attributes.length; i++) {{
      const a = el.attributes[i];
      const val = (isPass && a.name.toLowerCase() === 'value') ? '••••••••' : clipStr(a.value, 2000);
      out.push([a.name, val]);
    }}
    return out;
  }}

  function buildSelector(el) {{
    if (!el || el.nodeType !== 1) return '';
    const parts = [];
    let cur = el;
    let guard = 0;
    while (cur && cur.nodeType === 1 && guard < 12) {{
      guard++;
      const tag = cur.tagName.toLowerCase();
      if (cur.id && /^[A-Za-z_][A-Za-z0-9_-]*$/.test(cur.id)) {{
        parts.unshift(tag + '#' + cur.id);
        break;
      }}
      let seg = tag;
      if (cur.classList && cur.classList.length > 0) {{
        const cls = Array.from(cur.classList).slice(0, 2).filter(c => /^[A-Za-z_-][A-Za-z0-9_-]*$/.test(c));
        if (cls.length) seg += '.' + cls.join('.');
      }}
      const parent = cur.parentElement;
      if (parent) {{
        let idx = 1, same = 0;
        for (let i = 0; i < parent.children.length; i++) {{
          const ch = parent.children[i];
          if (ch.tagName === cur.tagName) {{
            same++;
            if (ch === cur) idx = same;
          }}
        }}
        if (same > 1) seg += ':nth-of-type(' + idx + ')';
      }}
      parts.unshift(seg);
      cur = parent;
    }}
    return parts.join(' > ');
  }}

  function buildXPath(el) {{
    if (!el || el.nodeType !== 1) return '';
    const parts = [];
    let cur = el;
    let guard = 0;
    while (cur && cur.nodeType === 1 && guard < 20) {{
      guard++;
      const tag = cur.tagName.toLowerCase();
      const parent = cur.parentElement;
      let idx = 1, same = 0;
      if (parent) {{
        for (let i = 0; i < parent.children.length; i++) {{
          const ch = parent.children[i];
          if (ch.tagName === cur.tagName) {{
            same++;
            if (ch === cur) idx = same;
          }}
        }}
      }}
      parts.unshift(same > 1 ? tag + '[' + idx + ']' : tag);
      cur = parent;
    }}
    return '/' + parts.join('/');
  }}

  function directText(el) {{
    let acc = '';
    for (let i = 0; i < el.childNodes.length; i++) {{
      const n = el.childNodes[i];
      if (n.nodeType === 3) {{
        const t = n.nodeValue ? n.nodeValue.trim() : '';
        if (t) {{
          if (acc) acc += ' ';
          acc += t;
          if (acc.length > 180) break;
        }}
      }}
    }}
    return clipStr(acc.replace(/\s+/g, ' ').trim(), 160);
  }}

  function elementBadge(el) {{
    let b = '<' + el.tagName.toLowerCase();
    if (el.id) b += '#' + clipStr(el.id, 28);
    else if (el.classList && el.classList.length) b += '.' + clipStr(el.classList[0], 28);
    return b + '>';
  }}

  function collectDomAndAttrs() {{
    const root = document.documentElement;
    if (!root) return {{ tree: null, treeTruncated: false, attrSummary: [], attrEntries: [], counts: {{}} }};

    let nidSeq = 0;
    let styleCount = 0;
    let treeTruncated = false;
    let maxDepth = 0;
    const elToNid = new WeakMap();

    function walkTree(el, depth) {{
      if (depth > maxDepth) maxDepth = depth;
      if (nidSeq >= MAX_DOM_NODES) {{
        treeTruncated = true;
        return null;
      }}
      const nid = ++nidSeq;
      elToNid.set(el, nid);
      const tag = el.tagName.toLowerCase();
      const attrs = readAttrs(el, true);
      const text = directText(el);
      let box = null;
      let hidden = false;
      let style = null;
      if (!SKIP_STYLE_TAGS.has(tag) && styleCount < MAX_STYLE_NODES) {{
        try {{
          const r = el.getBoundingClientRect();
          box = [Math.round(r.x), Math.round(r.y), Math.round(r.width), Math.round(r.height)];
          const cs = window.getComputedStyle(el);
          if (cs) {{
            hidden = cs.display === 'none' || cs.visibility === 'hidden' || cs.opacity === '0' || (r.width === 0 && r.height === 0);
            style = {{
              display: cs.display,
              position: cs.position,
              color: cs.color,
              bg: cs.backgroundColor,
              font: clipStr(cs.fontFamily, 80),
              fontSize: cs.fontSize,
              fontWeight: cs.fontWeight,
              margin: cs.margin,
              padding: cs.padding,
              zIndex: cs.zIndex,
              opacity: cs.opacity,
              overflow: cs.overflow
            }};
            styleCount++;
          }}
        }} catch (_) {{}}
      }} else if (SKIP_STYLE_TAGS.has(tag)) {{
        hidden = true;
      }}

      const children = [];
      const childEls = el.children;
      const totalChildren = childEls ? childEls.length : 0;
      for (let i = 0; i < totalChildren; i++) {{
        if (nidSeq >= MAX_DOM_NODES) {{
          treeTruncated = true;
          break;
        }}
        const ch = walkTree(childEls[i], depth + 1);
        if (ch) children.push(ch);
      }}

      return {{
        nid,
        tag,
        attrs,
        text,
        selector: buildSelector(el),
        xpath: buildXPath(el),
        box,
        hidden,
        style,
        childCount: totalChildren,
        children
      }};
    }}

    const tree = walkTree(root, 0);

    // Полный индекс всех атрибутов по всему DOM (до 15 000 элементов)
    const allEls = document.querySelectorAll('*');
    const totalElements = allEls.length;
    const scanLimit = Math.min(totalElements, MAX_ATTR_SCAN_ELS);
    const attrMap = new Map();
    const attrEntries = [];
    let totalAttrs = 0;
    let dataAttrs = 0;
    let ariaAttrs = 0;
    let eventAttrs = 0;

    for (let i = 0; i < scanLimit; i++) {{
      const el = allEls[i];
      const tag = el.tagName.toLowerCase();
      const isPass = tag === 'input' && String(el.getAttribute('type') || '').toLowerCase() === 'password';
      const attrs = el.attributes;
      if (!attrs || attrs.length === 0) continue;
      const nid = elToNid.get(el) || 0;
      const badge = elementBadge(el);
      for (let j = 0; j < attrs.length; j++) {{
        const a = attrs[j];
        const name = a.name;
        const kind = attrKind(name);
        const val = (isPass && name.toLowerCase() === 'value') ? '••••••••' : clipStr(a.value, 600);
        totalAttrs++;
        if (kind === 'data') dataAttrs++;
        else if (kind === 'aria') ariaAttrs++;
        else if (kind === 'event') eventAttrs++;

        const key = name.toLowerCase();
        const prev = attrMap.get(key);
        if (prev) prev.count++;
        else attrMap.set(key, {{ name: key, count: 1, kind }});

        if (attrEntries.length < MAX_ATTR_ENTRIES) {{
          attrEntries.push([nid, tag, badge, name, val, kind]);
        }}
      }}
    }}

    // Подсчёт комментариев (быстрый обход)
    let comments = 0;
    try {{
      const tw = document.createTreeWalker(document, NodeFilter.SHOW_COMMENT);
      while (tw.nextNode() && comments < 10000) comments++;
    }} catch (_) {{}}

    const attrSummary = Array.from(attrMap.values()).sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
    return {{
      tree,
      treeTruncated,
      attrSummary,
      attrEntries,
      counts: {{
        elements: totalElements,
        scannedElements: scanLimit,
        totalAttrs,
        uniqueAttrNames: attrSummary.length,
        dataAttrs,
        ariaAttrs,
        eventAttrs,
        comments,
        maxDepth
      }}
    }};
  }}

  function collectMetaAndResources(baseUrl) {{
    const metas = [];
    document.querySelectorAll('meta').forEach((m) => {{
      const attrs = readAttrs(m, false);
      const name = m.getAttribute('name') || '';
      const prop = m.getAttribute('property') || '';
      const httpEq = m.getAttribute('http-equiv') || '';
      const charset = m.getAttribute('charset') || '';
      const key = prop || name || httpEq || (charset ? 'charset' : '(meta)');
      const content = charset || m.getAttribute('content') || '';
      const kl = key.toLowerCase();
      let category = 'other';
      if (kl.startsWith('og:') || kl.startsWith('article:') || kl.startsWith('fb:')) category = 'og';
      else if (kl.startsWith('twitter:')) category = 'twitter';
      else if (httpEq) category = 'http';
      else if (charset || ['description','keywords','viewport','robots','author','theme-color','color-scheme','generator','application-name','referrer'].includes(kl)) category = 'basic';
      metas.push({{ category, key, content: clipStr(content, 1000), attrs }});
    }});

    const headLinks = [];
    document.querySelectorAll('link').forEach((l) => {{
      headLinks.push({{
        rel: l.getAttribute('rel') || '',
        href: l.href || l.getAttribute('href') || '',
        rawHref: l.getAttribute('href') || '',
        type: l.getAttribute('type') || '',
        sizes: l.getAttribute('sizes') || '',
        media: l.getAttribute('media') || '',
        attrs: readAttrs(l, false)
      }});
    }});

    const jsonLd = [];
    document.querySelectorAll('script[type="application/ld+json"]').forEach((s) => {{
      if (jsonLd.length < 16) {{
        const t = (s.textContent || '').trim();
        if (t) jsonLd.push(clipStr(t, 40000));
      }}
    }});

    const styles = [];
    const styleEls = document.querySelectorAll('link[rel~="stylesheet"], style');
    for (let i = 0; i < styleEls.length && styles.length < MAX_STYLES; i++) {{
      const el = styleEls[i];
      if (el.tagName.toLowerCase() === 'link') {{
        let rulesCount = null;
        try {{ if (el.sheet && el.sheet.cssRules) rulesCount = el.sheet.cssRules.length; }} catch (_) {{}}
        styles.push({{
          kind: 'link',
          href: el.href || el.getAttribute('href') || '',
          rawHref: el.getAttribute('href') || '',
          media: el.getAttribute('media') || '',
          disabled: !!el.disabled,
          rulesCount,
          size: null,
          preview: '',
          attrs: readAttrs(el, false)
        }});
      }} else {{
        const txt = el.textContent || '';
        let rulesCount = null;
        try {{ if (el.sheet && el.sheet.cssRules) rulesCount = el.sheet.cssRules.length; }} catch (_) {{}}
        styles.push({{
          kind: 'inline',
          href: '',
          rawHref: '',
          media: el.getAttribute('media') || '',
          disabled: !!el.disabled,
          rulesCount,
          size: txt.length,
          preview: clipStr(txt.trim(), 240),
          attrs: readAttrs(el, false)
        }});
      }}
    }}

    const scripts = [];
    const scriptEls = document.querySelectorAll('script');
    for (let i = 0; i < scriptEls.length && scripts.length < MAX_SCRIPTS; i++) {{
      const el = scriptEls[i];
      const rawSrc = el.getAttribute('src') || '';
      const txt = rawSrc ? '' : (el.textContent || '');
      scripts.push({{
        kind: rawSrc ? 'external' : 'inline',
        src: rawSrc ? (el.src || rawSrc) : '',
        rawSrc,
        type: el.getAttribute('type') || 'text/javascript',
        async: el.hasAttribute('async'),
        defer: el.hasAttribute('defer'),
        nomodule: el.hasAttribute('nomodule'),
        integrity: el.getAttribute('integrity') || '',
        crossorigin: el.getAttribute('crossorigin') || '',
        size: rawSrc ? null : txt.length,
        preview: rawSrc ? '' : clipStr(txt.trim(), 220),
        attrs: readAttrs(el, false)
      }});
    }}

    let pageHost = '';
    try {{ pageHost = new URL(baseUrl).host; }} catch (_) {{}}
    const links = [];
    const aEls = document.querySelectorAll('a[href]');
    for (let i = 0; i < aEls.length && links.length < MAX_LINKS; i++) {{
      const a = aEls[i];
      const rawHref = a.getAttribute('href') || '';
      const resolved = a.href || rawHref;
      let external = false;
      try {{
        const u = new URL(resolved);
        external = (u.protocol === 'http:' || u.protocol === 'https:') && !!pageHost && u.host !== pageHost;
      }} catch (_) {{}}
      links.push({{
        text: clipStr((a.textContent || '').replace(/\s+/g, ' ').trim(), 140),
        href: resolved,
        rawHref,
        target: a.getAttribute('target') || '',
        rel: a.getAttribute('rel') || '',
        download: a.hasAttribute('download'),
        external,
        attrs: readAttrs(a, false)
      }});
    }}

    const media = [];
    const mediaEls = document.querySelectorAll('img, video, audio, iframe, svg, canvas');
    for (let i = 0; i < mediaEls.length && media.length < MAX_MEDIA; i++) {{
      const el = mediaEls[i];
      const tag = el.tagName.toLowerCase();
      let rawSrc = el.getAttribute('src') || el.getAttribute('data-src') || '';
      let resolved = el.currentSrc || el.src || rawSrc;
      if ((tag === 'video' || tag === 'audio') && !rawSrc) {{
        const srcChild = el.querySelector('source[src]');
        if (srcChild) {{
          rawSrc = srcChild.getAttribute('src') || '';
          resolved = srcChild.src || rawSrc;
        }}
      }}
      let w = 0, h = 0;
      try {{ const r = el.getBoundingClientRect(); w = Math.round(r.width); h = Math.round(r.height); }} catch (_) {{}}
      media.push({{
        tag,
        src: clipStr(String(resolved || ''), 1200),
        rawSrc: clipStr(rawSrc, 1200),
        alt: clipStr(el.getAttribute('alt') || el.getAttribute('title') || el.getAttribute('aria-label') || '', 160),
        naturalW: el.naturalWidth || el.videoWidth || 0,
        naturalH: el.naturalHeight || el.videoHeight || 0,
        w,
        h,
        loading: el.getAttribute('loading') || '',
        attrs: readAttrs(el, false)
      }});
    }}

    const forms = [];
    const formEls = document.querySelectorAll('form');
    for (let i = 0; i < formEls.length && forms.length < MAX_FORMS; i++) {{
      const f = formEls[i];
      const fields = [];
      f.querySelectorAll('input, select, textarea, button').forEach((inp) => {{
        if (fields.length >= 60) return;
        const tag = inp.tagName.toLowerCase();
        const type = tag === 'input' ? (inp.getAttribute('type') || 'text') : tag;
        fields.push({{
          tag,
          type,
          name: inp.getAttribute('name') || '',
          id: inp.id || '',
          placeholder: clipStr(inp.getAttribute('placeholder') || '', 100),
          required: inp.hasAttribute('required'),
          disabled: inp.hasAttribute('disabled'),
          autocomplete: inp.getAttribute('autocomplete') || '',
          attrs: readAttrs(inp, true)
        }});
      }});
      forms.push({{
        id: f.id || '',
        name: f.getAttribute('name') || '',
        action: f.action || f.getAttribute('action') || '',
        method: (f.getAttribute('method') || 'GET').toUpperCase(),
        enctype: f.getAttribute('enctype') || '',
        target: f.getAttribute('target') || '',
        attrs: readAttrs(f, false),
        fields
      }});
    }}

    return {{
      metas,
      headLinks,
      jsonLd,
      styles,
      scripts,
      links,
      media,
      forms,
      totalCounts: {{
        metas: metas.length,
        headLinks: headLinks.length,
        stylesheets: document.querySelectorAll('link[rel~="stylesheet"]').length,
        inlineStyles: document.querySelectorAll('style').length,
        scripts: scriptEls.length,
        links: aEls.length,
        images: document.querySelectorAll('img').length,
        media: mediaEls.length,
        forms: formEls.length,
        inputs: document.querySelectorAll('input, select, textarea').length,
        iframes: document.querySelectorAll('iframe').length
      }}
    }};
  }}

  async function run() {{
    const effectiveUrl = URL_OVERRIDE || location.href || '';
    const doctype = serializeDoctype();
    const fullDom = (doctype ? doctype + '\n' : '') + (document.documentElement ? document.documentElement.outerHTML : '');
    const domTruncated = fullDom.length > MAX_HTML;
    const domHtml = clipStr(fullDom, MAX_HTML);

    const domData = collectDomAndAttrs();
    const resData = collectMetaAndResources(effectiveUrl);

    let parsedUrl = null;
    try {{ parsedUrl = new URL(effectiveUrl); }} catch (_) {{}}
    const queryParams = [];
    if (parsedUrl) {{
      parsedUrl.searchParams.forEach((v, k) => {{
        if (queryParams.length < 100) queryParams.push([k, clipStr(v, 500)]);
      }});
    }}

    let timing = null;
    try {{
      const nav = performance.getEntriesByType('navigation')[0];
      if (nav) {{
        timing = {{
          ttfbMs: Math.round(nav.responseStart - nav.requestStart),
          dclMs: Math.round(nav.domContentLoadedEventEnd),
          loadMs: Math.round(nav.loadEventEnd),
          transferSize: nav.transferSize || 0,
          protocol: nav.nextHopProtocol || ''
        }};
      }}
    }} catch (_) {{}}

    let rawHtml = null;
    let rawTruncated = false;
    let httpInfo = null;
    if (!URL_OVERRIDE && (location.protocol === 'http:' || location.protocol === 'https:')) {{
      try {{
        const ctrl = new AbortController();
        const timer = setTimeout(() => ctrl.abort(), 2500);
        const resp = await fetch(location.href, {{
          credentials: 'include',
          cache: 'force-cache',
          signal: ctrl.signal
        }});
        clearTimeout(timer);
        const headers = [];
        resp.headers.forEach((v, k) => {{
          if (k.toLowerCase() !== 'set-cookie') headers.push([k, clipStr(v, 1000)]);
        }});
        httpInfo = {{ status: resp.status, statusText: resp.statusText || '', headers }};
        const text = await resp.text();
        rawTruncated = text.length > MAX_HTML;
        rawHtml = clipStr(text, MAX_HTML);
      }} catch (_) {{}}
    }}

    const payload = {{
      kind: 'snapshot',
      mode: 'live',
      url: effectiveUrl,
      title: document.title || '',
      doctype,
      rawHtml,
      rawTruncated,
      domHtml,
      domTruncated,
      http: httpInfo,
      doc: {{
        url: effectiveUrl,
        origin: parsedUrl ? parsedUrl.origin : (location.origin || ''),
        protocol: parsedUrl ? parsedUrl.protocol : (location.protocol || ''),
        host: parsedUrl ? parsedUrl.host : (location.host || ''),
        pathname: parsedUrl ? parsedUrl.pathname : (location.pathname || ''),
        search: parsedUrl ? parsedUrl.search : (location.search || ''),
        hash: parsedUrl ? parsedUrl.hash : (location.hash || ''),
        queryParams,
        title: document.title || '',
        doctype,
        characterSet: document.characterSet || '',
        contentType: document.contentType || '',
        compatMode: document.compatMode || '',
        readyState: document.readyState || '',
        dir: document.dir || (document.documentElement && document.documentElement.getAttribute('dir')) || '',
        lang: (document.documentElement && document.documentElement.getAttribute('lang')) || '',
        referrer: document.referrer || '',
        lastModified: document.lastModified || '',
        viewport: {{
          w: window.innerWidth || 0,
          h: window.innerHeight || 0,
          dpr: window.devicePixelRatio || 1,
          scrollW: document.documentElement ? document.documentElement.scrollWidth : 0,
          scrollH: document.documentElement ? document.documentElement.scrollHeight : 0
        }},
        htmlAttrs: readAttrs(document.documentElement, false),
        bodyAttrs: readAttrs(document.body, false),
        timing,
        counts: Object.assign({{}}, domData.counts, resData.totalCounts)
      }},
      domTree: domData.tree,
      domTreeTruncated: domData.treeTruncated,
      attrSummary: domData.attrSummary,
      attrEntries: domData.attrEntries,
      metas: resData.metas,
      headLinks: resData.headLinks,
      jsonLd: resData.jsonLd,
      styles: resData.styles,
      scripts: resData.scripts,
      links: resData.links,
      media: resData.media,
      forms: resData.forms
    }};

    window.chrome.webview.postMessage(
      'VIOLET_SRC_SNAP|' + TOKEN + '|' + REQ_ID + '|' + JSON.stringify(payload)
    );
  }}

  run().catch((err) => {{
    try {{
      window.chrome.webview.postMessage(
        'VIOLET_SRC_SNAP|' + TOKEN + '|' + REQ_ID + '|' + JSON.stringify({{
          kind: 'error',
          url: URL_OVERRIDE || location.href || '',
          error: String(err && err.message ? err.message : err)
        }})
      );
    }} catch (_) {{}}
  }});
}})({tok_js}, {req_id}, {override_js});"#
    )
}

/// Разбирает заголовок IPC-снимка `VIOLET_SRC_SNAP|<token>|<req_id>|<payload_json>` без разбора самого JSON.
pub fn parse_snapshot_envelope(body: &str) -> Option<(&str, u64, &str)> {
    let rest = body.strip_prefix("VIOLET_SRC_SNAP|")?;
    let (token, rest) = rest.split_once('|')?;
    let (req_str, payload_json) = rest.split_once('|')?;
    let req_id = req_str.parse::<u64>().ok()?;
    Some((token, req_id, payload_json))
}

// ─────────── Фоновая загрузка для прямого view-source:<url> ───────────

#[derive(Clone, Debug)]
pub struct FetchedSource {
    pub url: String,
    pub html: String,
    pub truncated: bool,
    pub status: Option<u32>,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct SourceFetchResult {
    pub tab_id: u64,
    pub req_id: u64,
    pub target_url: String,
    pub outcome: Result<FetchedSource, String>,
}

/// Формирует JSON-сообщение для `source_viewer.html` из результата фоновой загрузки (`fetch` / `file://`).
/// В просмотрщике переданный HTML разбирается через `DOMParser`, заполняя все 5 вкладок.
pub fn build_fetched_message_json(target_url: &str, outcome: Result<&FetchedSource, &str>) -> String {
    match outcome {
        Ok(f) => {
            let mut out = String::with_capacity(f.html.len() + 512);
            out.push_str("{\"kind\":\"fetched\",\"url\":");
            out.push_str(&json_quote(&f.url));
            out.push_str(",\"rawHtml\":");
            out.push_str(&json_quote(&f.html));
            out.push_str(",\"rawTruncated\":");
            out.push_str(if f.truncated { "true" } else { "false" });
            if let Some(st) = f.status {
                out.push_str(",\"http\":{\"status\":");
                out.push_str(&st.to_string());
                out.push_str(",\"statusText\":");
                out.push_str(&json_quote(&f.status_text));
                out.push_str(",\"headers\":[");
                for (i, (k, v)) in f.headers.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push('[');
                    out.push_str(&json_quote(k));
                    out.push(',');
                    out.push_str(&json_quote(v));
                    out.push(']');
                }
                out.push_str("]}");
            } else {
                out.push_str(",\"http\":null");
            }
            out.push('}');
            out
        }
        Err(msg) => {
            format!(
                "{{\"kind\":\"error\",\"url\":{},\"error\":{}}}",
                json_quote(target_url),
                json_quote(msg)
            )
        }
    }
}

/// Формирует JSON-сообщение об изменении языка интерфейса для открытых вкладок просмотрщика.
pub fn build_lang_message_json(lang: Lang) -> String {
    format!("{{\"kind\":\"lang\",\"lang\":{}}}", json_quote(lang.key()))
}

/// Формирует JSON-сообщение с уведомлением (тостом) для вкладки просмотрщика.
pub fn build_toast_message_json(text: &str, is_error: bool) -> String {
    format!(
        "{{\"kind\":\"toast\",\"text\":{},\"error\":{}}}",
        json_quote(text),
        if is_error { "true" } else { "false" }
    )
}

/// Асинхронно загружает HTML и HTTP-заголовки для прямого `view-source:<url>` (`http://`, `https://`, `file://`).
pub fn spawn_fetch_url(
    tab_id: u64,
    req_id: u64,
    url: String,
    lang: Lang,
    done: impl FnOnce(SourceFetchResult) + Send + 'static,
) {
    let _ = std::thread::Builder::new().name("violet-view-source".into()).spawn(move || {
        let outcome = fetch_url_blocking(&url, lang);
        done(SourceFetchResult { tab_id, req_id, target_url: url, outcome });
    });
}

fn fetch_url_blocking(url: &str, lang: Lang) -> Result<FetchedSource, String> {
    let trimmed = url.trim();
    if let Some(path) = file_url_to_path(trimmed) {
        let bytes = std::fs::read(&path).map_err(|e| match lang {
            Lang::Ru => format!("Не удалось прочитать файл: {e}"),
            Lang::En => format!("Failed to read file: {e}"),
        })?;
        let truncated = bytes.len() > MAX_FETCH_BYTES;
        let slice = &bytes[..bytes.len().min(MAX_FETCH_BYTES)];
        let html = String::from_utf8_lossy(slice).into_owned();
        return Ok(FetchedSource {
            url: trimmed.to_string(),
            html,
            truncated,
            status: None,
            status_text: String::new(),
            headers: Vec::new(),
        });
    }
    fetch_http_blocking(trimmed, lang)
}

fn file_url_to_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file:///").or_else(|| url.strip_prefix("file://"))?;
    let clean = rest.split(['?', '#']).next().unwrap_or(rest);
    let decoded = percent_decode(clean);
    #[cfg(target_os = "windows")]
    let path_str = decoded.replace('/', "\\");
    #[cfg(not(target_os = "windows"))]
    let path_str = if url.starts_with("file:///") && !decoded.starts_with('/') {
        format!("/{decoded}")
    } else {
        decoded
    };
    Some(PathBuf::from(path_str))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(target_os = "windows")]
struct HInternet(*mut c_void);
#[cfg(target_os = "windows")]
impl Drop for HInternet {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn wide_z(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(target_os = "windows")]
fn split_http_url(url: &str) -> Option<(bool, &str, u16, &str)> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return None;
    };
    let rest = rest.split('#').next().unwrap_or(rest);
    let (authority, path) = match rest.find(['/', '?']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let path_str = if path.starts_with('?') {
        return None;
    } else {
        path
    };
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let default_port = if https { 443 } else { 80 };
    let (host, port) = if authority.starts_with('[') {
        let end = authority.find(']')?;
        let host = &authority[1..end];
        let port = authority[end + 1..]
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        (host, port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            (h, port)
        } else {
            (authority, default_port)
        }
    } else {
        (authority, default_port)
    };
    if host.is_empty() {
        return None;
    }
    Some((https, host, port, path_str))
}

#[cfg(target_os = "windows")]
fn normalize_http_url_for_winhttp(url: &str) -> String {
    let no_hash = url.split('#').next().unwrap_or(url);
    if let Some((scheme, rest)) = no_hash.split_once("://") {
        if let Some(q_idx) = rest.find('?') {
            let before_q = &rest[..q_idx];
            if !before_q.contains('/') {
                return format!("{scheme}://{before_q}/{}", &rest[q_idx..]);
            }
        }
    }
    no_hash.to_string()
}

fn parse_raw_http_headers(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let skip_first = raw.lines().next().is_some_and(|l| l.trim_start().starts_with("HTTP/"));
    for line in raw.lines().skip(usize::from(skip_first)) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((name, val)) = line.split_once(':') {
            let name = name.trim();
            let val = val.trim();
            if name.is_empty() {
                continue;
            }
            if name.eq_ignore_ascii_case("set-cookie") {
                out.push((name.to_string(), "[redacted]".to_string()));
            } else {
                out.push((name.to_string(), val.chars().take(1000).collect()));
            }
        }
    }
    out
}

#[cfg(target_os = "windows")]
fn fetch_http_blocking(url: &str, lang: Lang) -> Result<FetchedSource, String> {
    let normalized = normalize_http_url_for_winhttp(url);
    let (https, host, port, path) = split_http_url(&normalized).ok_or_else(|| {
        lang.pick("Некорректный адрес страницы", "Invalid page URL").to_string()
    })?;
    let ua_w = wide_z("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Violet/0.5");
    let host_w = wide_z(host);
    let path_w = wide_z(path);
    let method_w = wide_z("GET");
    let net_err = || {
        lang.pick("Не удалось загрузить исходный код страницы", "Failed to load page source")
            .to_string()
    };

    unsafe {
        let mut h_session = WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if h_session.is_null() {
            h_session = WinHttpOpen(
                PCWSTR(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
        }
        if h_session.is_null() {
            return Err(net_err());
        }
        let session = HInternet(h_session);
        let _ = WinHttpSetTimeouts(
            session.0,
            FETCH_TIMEOUT_MS,
            FETCH_TIMEOUT_MS,
            FETCH_TIMEOUT_MS,
            FETCH_TIMEOUT_MS,
        );

        let h_conn = WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0);
        if h_conn.is_null() {
            return Err(net_err());
        }
        let conn = HInternet(h_conn);

        let flags = if https { WINHTTP_FLAG_SECURE } else { Default::default() };
        let h_req = WinHttpOpenRequest(
            conn.0,
            PCWSTR(method_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if h_req.is_null() {
            return Err(net_err());
        }
        let req = HInternet(h_req);

        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        let _ = WinHttpSetOption(Some(req.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&policy.to_ne_bytes()));
        let decomp = WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE;
        let _ = WinHttpSetOption(Some(req.0), WINHTTP_OPTION_DECOMPRESSION, Some(&decomp.to_ne_bytes()));

        let accept = wide_z("Accept: text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8\r\n");
        let _ = WinHttpAddRequestHeaders(
            req.0,
            &accept[..accept.len() - 1],
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        );

        WinHttpSendRequest(req.0, None, None, 0, 0, 0).map_err(|_| net_err())?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|_| net_err())?;

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        );

        let status_text = query_wide_header(req.0, WINHTTP_QUERY_STATUS_TEXT).unwrap_or_default();
        let raw_headers = query_wide_header(req.0, WINHTTP_QUERY_RAW_HEADERS_CRLF).unwrap_or_default();
        let headers = parse_raw_http_headers(&raw_headers);

        let mut buf = Vec::with_capacity(32 * 1024);
        let mut truncated = false;
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(req.0, &mut avail).map_err(|_| net_err())?;
            if avail == 0 {
                break;
            }
            let remaining = MAX_FETCH_BYTES.saturating_sub(buf.len());
            if remaining == 0 {
                truncated = true;
                break;
            }
            let to_read = (avail as usize).min(remaining) as u32;
            let start = buf.len();
            buf.resize(start + to_read as usize, 0);
            let mut read: u32 = 0;
            WinHttpReadData(req.0, buf[start..].as_mut_ptr() as *mut c_void, to_read, &mut read)
                .map_err(|_| net_err())?;
            buf.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }

        let html = String::from_utf8_lossy(&buf).into_owned();
        Ok(FetchedSource {
            url: url.to_string(),
            html,
            truncated,
            status: (status != 0).then_some(status),
            status_text,
            headers,
        })
    }
}

#[cfg(target_os = "windows")]
unsafe fn query_wide_header(h_req: *mut c_void, query: u32) -> Option<String> {
    let mut len: u32 = 0;
    let _ = unsafe {
        WinHttpQueryHeaders(h_req, query, PCWSTR::null(), None, &mut len, std::ptr::null_mut())
    };
    if len == 0 || len > 256 * 1024 {
        return None;
    }
    let mut wide = vec![0u16; (len as usize).div_ceil(2) + 1];
    let mut actual_len = (wide.len() * 2) as u32;
    unsafe {
        WinHttpQueryHeaders(
            h_req,
            query,
            PCWSTR::null(),
            Some(wide.as_mut_ptr() as *mut c_void),
            &mut actual_len,
            std::ptr::null_mut(),
        )
    }
    .ok()?;
    let units = (actual_len as usize / 2).min(wide.len());
    let text = String::from_utf16_lossy(&wide[..units]);
    Some(text.trim_end_matches('\0').to_string())
}

#[cfg(target_os = "macos")]
fn fetch_http_blocking(url: &str, lang: Lang) -> Result<FetchedSource, String> {
    let ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Violet/0.5";
    let resp = crate::platform::mac::http_get(
        url,
        ua,
        &[("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")],
        MAX_FETCH_BYTES + 1,
        FETCH_TIMEOUT_MS as u64,
        true,
    )
    .map_err(|_| {
        lang.pick("Не удалось загрузить исходный код страницы", "Failed to load page source")
            .to_string()
    })?;
    let truncated = resp.body.len() > MAX_FETCH_BYTES;
    let slice = &resp.body[..resp.body.len().min(MAX_FETCH_BYTES)];
    let html = String::from_utf8_lossy(slice).into_owned();
    let headers = parse_raw_http_headers(&resp.raw_headers);
    Ok(FetchedSource {
        url: url.to_string(),
        html,
        truncated,
        status: (resp.status != 0).then_some(resp.status),
        status_text: resp.status_text,
        headers,
    })
}

// ─────────── Диалог «Сохранить .html» (Windows / macOS) ───────────

pub fn pick_and_save_html(
    default_name: String,
    html: String,
    lang: Lang,
    done: impl FnOnce(Result<Option<PathBuf>, String>) + Send + 'static,
) {
    let _ = std::thread::Builder::new().name("violet-save-source".into()).spawn(move || {
        let Some(path) = pick_save_html_path_blocking(&default_name, lang) else {
            done(Ok(None));
            return;
        };
        let res = std::fs::write(&path, html.as_bytes()).map(|()| Some(path)).map_err(|e| match lang {
            Lang::Ru => format!("Не удалось сохранить файл: {e}"),
            Lang::En => format!("Failed to save file: {e}"),
        });
        done(res);
    });
}

#[cfg(target_os = "windows")]
fn pick_save_html_path_blocking(default_name: &str, lang: Lang) -> Option<PathBuf> {
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let res = (|| -> windows_core::Result<PathBuf> {
            let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            let opts = dialog.GetOptions()?;
            dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_OVERWRITEPROMPT)?;
            let title = wide_z(lang.pick("Сохранить исходный код страницы", "Save page source"));
            let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
            let f1_name = wide_z(lang.pick("HTML-документ (*.html; *.htm)", "HTML Document (*.html; *.htm)"));
            let f1_spec = wide_z("*.html;*.htm");
            let f2_name = wide_z(lang.pick("Все файлы (*.*)", "All Files (*.*)"));
            let f2_spec = wide_z("*.*");
            let filters = [
                COMDLG_FILTERSPEC { pszName: PCWSTR(f1_name.as_ptr()), pszSpec: PCWSTR(f1_spec.as_ptr()) },
                COMDLG_FILTERSPEC { pszName: PCWSTR(f2_name.as_ptr()), pszSpec: PCWSTR(f2_spec.as_ptr()) },
            ];
            let _ = dialog.SetFileTypes(&filters);
            let ext = wide_z("html");
            let _ = dialog.SetDefaultExtension(PCWSTR(ext.as_ptr()));
            let def = wide_z(default_name);
            let _ = dialog.SetFileName(PCWSTR(def.as_ptr()));
            dialog.Show(None)?;
            let item = dialog.GetResult()?;
            let pw = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = pw.to_string()?;
            CoTaskMemFree(Some(pw.0 as *const _));
            Ok(PathBuf::from(text))
        })();
        if com_ok {
            CoUninitialize();
        }
        res.ok()
    }
}

#[cfg(target_os = "macos")]
fn pick_save_html_path_blocking(default_name: &str, lang: Lang) -> Option<PathBuf> {
    crate::platform::mac::pick_save_file(
        lang.pick("Сохранить исходный код страницы", "Save page source"),
        default_name,
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_source_url_helpers_normalize_and_roundtrip() {
        assert!(is_view_source_url("view-source:https://example.com"));
        assert!(is_view_source_url("VIEW-SOURCE:https://example.com"));
        assert!(!is_view_source_url("https://example.com"));

        assert_eq!(strip_view_source_prefix("view-source:https://a.test"), Some("https://a.test"));
        assert_eq!(strip_view_source_prefix("https://a.test"), None);

        assert_eq!(make_view_source_url("https://example.com"), "view-source:https://example.com");
        assert_eq!(make_view_source_url("view-source:https://example.com"), "view-source:https://example.com");
        assert_eq!(make_view_source_url(""), "view-source:violet://home");
        assert_eq!(make_view_source_url("about:blank"), "view-source:violet://home");

        assert_eq!(
            normalize_view_source_input("view-source:example.com"),
            Some("view-source:https://example.com".into())
        );
        assert_eq!(
            normalize_view_source_input("view-source:localhost:3000/test"),
            Some("view-source:http://localhost:3000/test".into())
        );
        assert_eq!(
            normalize_view_source_input("view-source:https://rust-lang.org/learn"),
            Some("view-source:https://rust-lang.org/learn".into())
        );
        assert_eq!(
            normalize_view_source_input("view-source:violet://home"),
            Some("view-source:violet://home".into())
        );
        assert_eq!(normalize_view_source_input("view-source:"), None);
        assert_eq!(normalize_view_source_input("https://example.com"), None);
    }

    #[test]
    fn titles_filenames_and_template_rendering_are_clean_and_safe() {
        assert_eq!(tab_title_for("violet://home", None, Lang::Ru), "Код: Главная");
        assert_eq!(tab_title_for("violet://home", None, Lang::En), "Source: Home");
        assert_eq!(tab_title_for("https://github.com", Some("GitHub"), Lang::Ru), "Код: GitHub");
        assert_eq!(tab_title_for("https://github.com", Some("Загрузка…"), Lang::Ru), "Код: github.com");

        assert_eq!(suggested_save_filename("https://www.example.com/a/b"), "example.com.html");
        assert_eq!(suggested_save_filename("violet://home"), "violet-home.html");
        assert_eq!(suggested_save_filename("http://localhost:8080/page"), "localhost.html");
        assert!(supports_native_view_source("https://example.com"));
        assert!(supports_native_view_source("http://localhost:3000"));
        assert!(supports_native_view_source("file:///C:/test.html"));
        assert!(!supports_native_view_source("violet://home"));

        for lang in Lang::ALL {
            let html = render_viewer_html(
                lang,
                "tok123",
                "https://example.com/<script>",
                "view-source:https://example.com/<script>",
                true,
                true,
            );
            assert!(!html.contains("{{LANG}}"));
            assert!(!html.contains("{{TITLE}}"));
            assert!(!html.contains("{{BOOT_CONFIG}}"));
            assert!(!html.contains("<title>Код: https://example.com/<script></title>"));
            assert!(html.contains("violet_source_ui"));
            for panel_id in ["panel-source", "panel-dom", "panel-attrs", "panel-meta", "panel-resources"] {
                assert!(html.contains(panel_id), "missing {panel_id}");
            }
        }

        let fetched = FetchedSource {
            url: "https://example.com".into(),
            html: "<!DOCTYPE html><html><body>Hi</body></html>".into(),
            truncated: false,
            status: Some(200),
            status_text: "OK".into(),
            headers: vec![("Content-Type".into(), "text/html".into())],
        };
        let ok_json = build_fetched_message_json("https://example.com", Ok(&fetched));
        assert!(ok_json.contains("\"kind\":\"fetched\""));
        assert!(ok_json.contains("\"status\":200"));
        assert!(ok_json.contains("Content-Type"));
        let err_json = build_fetched_message_json("https://example.com", Err("timeout"));
        assert!(err_json.contains("\"kind\":\"error\""));
        assert!(err_json.contains("timeout"));
        assert!(build_lang_message_json(Lang::En).contains("\"en\""));
        assert!(build_toast_message_json("Saved", false).contains("\"error\":false"));
    }

    #[test]
    fn header_parsing_redacts_set_cookie_and_keeps_others() {
        let raw = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nSet-Cookie: sid=secret123; HttpOnly\r\nX-Frame-Options: DENY\r\n";
        let headers = parse_raw_http_headers(raw);
        assert_eq!(headers.len(), 3);
        assert_eq!(headers[0], ("Content-Type".into(), "text/html; charset=utf-8".into()));
        assert_eq!(headers[1], ("Set-Cookie".into(), "[redacted]".into()));
        assert_eq!(headers[2], ("X-Frame-Options".into(), "DENY".into()));
    }

    #[test]
    fn snapshot_script_contains_token_and_password_masking() {
        let js = build_snapshot_script("abc_token", 42, None);
        assert!(js.contains("\"abc_token\""));
        assert!(js.contains("42"));
        assert!(js.contains("VIOLET_SRC_SNAP|"));
        assert!(js.contains("password"));
        assert_eq!(
            parse_snapshot_envelope("VIOLET_SRC_SNAP|tok|99|{\"kind\":\"snapshot\"}"),
            Some(("tok", 99, "{\"kind\":\"snapshot\"}"))
        );
        assert_eq!(parse_snapshot_envelope("invalid"), None);
    }
}
