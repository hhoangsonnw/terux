use serde_json::Value;

pub const DEFAULT_MAX_ELEMENTS: usize = 150;
pub const MAX_ELEMENTS_LIMIT: usize = 500;
pub const DEFAULT_MAX_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_TEXT_BYTES_LIMIT: usize = 128 * 1024;
pub const MAX_EVAL_SCRIPT_BYTES: usize = 32 * 1024;
pub const MAX_EVAL_RESULT_BYTES: usize = 256 * 1024;

const RESOLVE_TARGET_JS: &str = r#"
function __tetraResolveTarget(target) {
  if (typeof target !== 'string' || !target.length) {
    throw new Error('target selector or element ref is required');
  }
  if (target.slice(0, 2) === '@e') {
    var refs = window.__tetraRefs;
    var el = refs && refs[target];
    if (!el || !el.isConnected) {
      throw new Error("element ref '" + target + "' is stale or unknown; run browser snapshot first");
    }
    return el;
  }
  var found = document.querySelector(target);
  if (!found) {
    throw new Error('no element matching selector: ' + target);
  }
  return found;
}
"#;

fn js_str(value: &str) -> Result<String, String> {
    serde_json::to_string(value).map_err(|e| format!("encode JavaScript string: {e}"))
}

fn require_non_empty<'a>(value: &'a str, label: &str) -> Result<&'a str, String> {
    if value.trim().is_empty() {
        return Err(format!("{label} is required"));
    }
    Ok(value)
}

pub fn build_snapshot_script(max_elements: usize, max_text_bytes: usize) -> String {
    let max_elements = max_elements.clamp(1, MAX_ELEMENTS_LIMIT);
    let max_text_bytes = max_text_bytes.clamp(256, MAX_TEXT_BYTES_LIMIT);
    format!(
        r#"(function() {{
  try {{
    var MAX_ELS = {max_elements};
    var MAX_TEXT = {max_text_bytes};
    window.__tetraRefs = Object.create(null);
    var selector = [
      'a[href]',
      'button',
      'input',
      'textarea',
      'select',
      'summary',
      '[role="button"]',
      '[role="link"]',
      '[role="textbox"]',
      '[role="searchbox"]',
      '[role="checkbox"]',
      '[role="radio"]',
      '[role="combobox"]',
      '[role="tab"]',
      '[role="menuitem"]',
      '[contenteditable="true"]',
      '[tabindex]:not([tabindex="-1"])'
    ].join(',');
    function isVisible(el) {{
      var st = window.getComputedStyle ? window.getComputedStyle(el) : null;
      if (st && (st.display === 'none' || st.visibility === 'hidden')) return false;
      var rect = el.getBoundingClientRect ? el.getBoundingClientRect() : null;
      return !!rect && (rect.width > 0 || rect.height > 0);
    }}
    function labelFor(el) {{
      var aria = el.getAttribute && el.getAttribute('aria-label');
      if (aria && aria.trim()) return aria.trim().slice(0, 120);
      if (el.id && window.CSS && typeof CSS.escape === 'function') {{
        var assoc = document.querySelector('label[for="' + CSS.escape(el.id) + '"]');
        if (assoc && assoc.innerText && assoc.innerText.trim()) {{
          return assoc.innerText.trim().slice(0, 120);
        }}
      }}
      var wrapping = el.closest && el.closest('label');
      if (wrapping && wrapping.innerText && wrapping.innerText.trim()) {{
        return wrapping.innerText.trim().slice(0, 120);
      }}
      return '';
    }}
    function truncateUtf8(str, limit) {{
      if (!str) return '';
      if (typeof TextEncoder === 'function') {{
        var enc = new TextEncoder();
        if (enc.encode(str).length <= limit) return str;
      }} else if (str.length * 3 <= limit) {{
        return str;
      }}
      var bytes = 0;
      var end = 0;
      for (var i = 0; i < str.length; i++) {{
        var cp = str.codePointAt(i);
        var step = cp > 0xffff ? 2 : 1;
        var b = cp <= 0x7f ? 1 : (cp <= 0x7ff ? 2 : (cp <= 0xffff ? 3 : 4));
        if (bytes + b > limit) break;
        bytes += b;
        end = i + step;
        if (step === 2) i++;
      }}
      return str.slice(0, end);
    }}
    var nodes = document.querySelectorAll(selector);
    var elements = [];
    var seen = typeof Set === 'function' ? new Set() : null;
    for (var i = 0; i < nodes.length && elements.length < MAX_ELS; i++) {{
      var el = nodes[i];
      if (seen) {{
        if (seen.has(el)) continue;
        seen.add(el);
      }}
      if (!isVisible(el)) continue;
      var idx = elements.length + 1;
      var refName = '@e' + idx;
      window.__tetraRefs[refName] = el;
      var tag = (el.tagName || '').toLowerCase();
      var inputType = typeof el.type === 'string' ? el.type.toLowerCase() : '';
      var isPassword = tag === 'input' && inputType === 'password';
      var val = null;
      if (tag === 'input' || tag === 'textarea' || tag === 'select') {{
        val = isPassword ? '[password]' : (typeof el.value === 'string' ? el.value.slice(0, 200) : null);
      }} else if (el.isContentEditable) {{
        val = (el.innerText || '').trim().slice(0, 200);
      }}
      var rect = el.getBoundingClientRect();
      var entry = {{
        ref: refName,
        tag: tag,
        type: inputType || null,
        role: (el.getAttribute && el.getAttribute('role')) || null,
        text: (el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 160),
        label: labelFor(el) || null,
        placeholder: (el.getAttribute && el.getAttribute('placeholder')) || null,
        href: tag === 'a' ? (el.getAttribute('href') || null) : null,
        name: (el.getAttribute && el.getAttribute('name')) || null,
        id: el.id || null,
        value: val,
        disabled: !!el.disabled,
        checked: (inputType === 'checkbox' || inputType === 'radio') ? !!el.checked : null,
        rect: {{
          x: Math.round(rect.left),
          y: Math.round(rect.top),
          width: Math.round(rect.width),
          height: Math.round(rect.height)
        }}
      }};
      elements.push(entry);
    }}
    var rawText = document.body ? (document.body.innerText || '') : '';
    var pageText = truncateUtf8(rawText.trim(), MAX_TEXT);
    var de = document.documentElement;
    return JSON.stringify({{
      ok: true,
      result: {{
        url: window.location.href,
        title: document.title || '',
        readyState: document.readyState || '',
        viewport: {{
          width: window.innerWidth || 0,
          height: window.innerHeight || 0,
          scrollX: Math.round(window.scrollX || 0),
          scrollY: Math.round(window.scrollY || 0),
          scrollWidth: de ? de.scrollWidth : 0,
          scrollHeight: de ? de.scrollHeight : 0
        }},
        text: pageText,
        elementCount: elements.length,
        elements: elements
      }}
    }});
  }} catch (err) {{
    return JSON.stringify({{
      ok: false,
      error: err && err.message ? String(err.message) : String(err)
    }});
  }}
}})()"#
    )
}

pub fn build_click_script(target: &str) -> Result<String, String> {
    let target = require_non_empty(target, "target")?;
    let target_js = js_str(target)?;
    Ok(format!(
        r#"(function() {{
  try {{
    {RESOLVE_TARGET_JS}
    var target = {target_js};
    var el = __tetraResolveTarget(target);
    if (typeof el.scrollIntoView === 'function') {{
      el.scrollIntoView({{ block: 'center', inline: 'nearest' }});
    }}
    if (typeof el.focus === 'function') {{
      el.focus();
    }}
    var events = ['pointerdown', 'mousedown', 'pointerup', 'mouseup'];
    for (var i = 0; i < events.length; i++) {{
      var name = events[i];
      if (name.indexOf('pointer') === 0 && typeof PointerEvent === 'function') {{
        el.dispatchEvent(new PointerEvent(name, {{ bubbles: true, cancelable: true }}));
      }} else {{
        el.dispatchEvent(new MouseEvent(name, {{ bubbles: true, cancelable: true, view: window }}));
      }}
    }}
    if (typeof el.click === 'function') {{
      el.click();
    }} else {{
      el.dispatchEvent(new MouseEvent('click', {{ bubbles: true, cancelable: true, view: window }}));
    }}
    var label = (el.innerText || el.value || '').replace(/\s+/g, ' ').trim().slice(0, 120);
    return JSON.stringify({{
      ok: true,
      result: {{
        clicked: true,
        target: target,
        tag: (el.tagName || '').toLowerCase(),
        text: label
      }}
    }});
  }} catch (err) {{
    return JSON.stringify({{
      ok: false,
      error: err && err.message ? String(err.message) : String(err)
    }});
  }}
}})()"#
    ))
}

const SET_NATIVE_VALUE_JS: &str = r#"
function __tetraSetValue(el, nextValue) {
  var tag = (el.tagName || '').toUpperCase();
  if (tag === 'INPUT' || tag === 'TEXTAREA') {
    var proto = tag === 'TEXTAREA'
      ? (window.HTMLTextAreaElement && HTMLTextAreaElement.prototype)
      : (window.HTMLInputElement && HTMLInputElement.prototype);
    var desc = proto && Object.getOwnPropertyDescriptor(proto, 'value');
    if (desc && typeof desc.set === 'function') {
      desc.set.call(el, nextValue);
    } else {
      el.value = nextValue;
    }
    return;
  }
  if (el.isContentEditable) {
    el.textContent = nextValue;
    return;
  }
  if ('value' in el) {
    el.value = nextValue;
    return;
  }
  throw new Error('target element is not editable');
}
"#;

pub fn build_fill_script(target: &str, value: &str) -> Result<String, String> {
    let target = require_non_empty(target, "target")?;
    let target_js = js_str(target)?;
    let value_js = js_str(value)?;
    Ok(format!(
        r#"(function() {{
  try {{
    {RESOLVE_TARGET_JS}
    {SET_NATIVE_VALUE_JS}
    var target = {target_js};
    var val = {value_js};
    var el = __tetraResolveTarget(target);
    if (el.disabled) {{
      throw new Error('target element is disabled');
    }}
    if (typeof el.scrollIntoView === 'function') {{
      el.scrollIntoView({{ block: 'center', inline: 'nearest' }});
    }}
    if (typeof el.focus === 'function') {{
      el.focus();
    }}
    __tetraSetValue(el, val);
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
    return JSON.stringify({{
      ok: true,
      result: {{
        filled: true,
        target: target,
        tag: (el.tagName || '').toLowerCase(),
        length: val.length
      }}
    }});
  }} catch (err) {{
    return JSON.stringify({{
      ok: false,
      error: err && err.message ? String(err.message) : String(err)
    }});
  }}
}})()"#
    ))
}

pub fn build_type_script(target: &str, text: &str, enter: bool) -> Result<String, String> {
    let target = require_non_empty(target, "target")?;
    if text.is_empty() && !enter {
        return Err("type requires non-empty text or enter=true".to_owned());
    }
    let target_js = js_str(target)?;
    let text_js = js_str(text)?;
    let enter_lit = if enter { "true" } else { "false" };
    Ok(format!(
        r#"(function() {{
  try {{
    {RESOLVE_TARGET_JS}
    {SET_NATIVE_VALUE_JS}
    var target = {target_js};
    var txt = {text_js};
    var sendEnter = {enter_lit};
    var el = __tetraResolveTarget(target);
    if (el.disabled) {{
      throw new Error('target element is disabled');
    }}
    if (typeof el.scrollIntoView === 'function') {{
      el.scrollIntoView({{ block: 'center', inline: 'nearest' }});
    }}
    if (typeof el.focus === 'function') {{
      el.focus();
    }}
    if (txt.length > 0) {{
      var current = el.isContentEditable ? (el.textContent || '') : (typeof el.value === 'string' ? el.value : '');
      __tetraSetValue(el, current + txt);
      el.dispatchEvent(new KeyboardEvent('keydown', {{ key: txt.slice(-1), bubbles: true, cancelable: true }}));
      el.dispatchEvent(new Event('input', {{ bubbles: true }}));
      el.dispatchEvent(new KeyboardEvent('keyup', {{ key: txt.slice(-1), bubbles: true, cancelable: true }}));
    }}
    if (sendEnter) {{
      var opts = {{ key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true, cancelable: true }};
      var notCancelled = el.dispatchEvent(new KeyboardEvent('keydown', opts));
      el.dispatchEvent(new KeyboardEvent('keypress', opts));
      el.dispatchEvent(new KeyboardEvent('keyup', opts));
      if (notCancelled && el.form && typeof el.form.requestSubmit === 'function') {{
        el.form.requestSubmit();
      }}
    }}
    return JSON.stringify({{
      ok: true,
      result: {{
        typed: true,
        target: target,
        length: txt.length,
        enter: sendEnter
      }}
    }});
  }} catch (err) {{
    return JSON.stringify({{
      ok: false,
      error: err && err.message ? String(err.message) : String(err)
    }});
  }}
}})()"#
    ))
}

pub fn build_select_script(target: &str, value: &str) -> Result<String, String> {
    let target = require_non_empty(target, "target")?;
    let target_js = js_str(target)?;
    let value_js = js_str(value)?;
    Ok(format!(
        r#"(function() {{
  try {{
    {RESOLVE_TARGET_JS}
    var target = {target_js};
    var wanted = {value_js};
    var el = __tetraResolveTarget(target);
    if ((el.tagName || '').toUpperCase() !== 'SELECT') {{
      throw new Error('target element is not a <select>');
    }}
    var chosen = null;
    var opts = el.options || [];
    for (var i = 0; i < opts.length; i++) {{
      if (opts[i].value === wanted) {{
        chosen = opts[i];
        break;
      }}
    }}
    if (!chosen) {{
      var norm = wanted.trim().toLowerCase();
      for (var j = 0; j < opts.length; j++) {{
        if ((opts[j].text || '').trim().toLowerCase() === norm) {{
          chosen = opts[j];
          break;
        }}
      }}
    }}
    if (!chosen) {{
      throw new Error('no option matching value or label: ' + wanted);
    }}
    el.value = chosen.value;
    chosen.selected = true;
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
    return JSON.stringify({{
      ok: true,
      result: {{
        selectedValue: chosen.value,
        selectedLabel: (chosen.text || '').trim()
      }}
    }});
  }} catch (err) {{
    return JSON.stringify({{
      ok: false,
      error: err && err.message ? String(err.message) : String(err)
    }});
  }}
}})()"#
    ))
}

pub fn build_scroll_script(
    to: Option<&str>,
    x: Option<f64>,
    y: Option<f64>,
    delta_x: Option<f64>,
    delta_y: Option<f64>,
) -> Result<String, String> {
    for val in [x, y, delta_x, delta_y].into_iter().flatten() {
        if !val.is_finite() {
            return Err("scroll coordinates must be finite numbers".to_owned());
        }
    }
    let has_abs = x.is_some() || y.is_some();
    let has_delta = delta_x.is_some() || delta_y.is_some();
    let mode_count = usize::from(to.is_some()) + usize::from(has_abs) + usize::from(has_delta);
    if mode_count == 0 {
        return Err("scroll requires --to, --x/--y, or --delta-x/--delta-y".to_owned());
    }
    if mode_count > 1 {
        return Err("pass only one of --to, --x/--y, or --delta-x/--delta-y".to_owned());
    }

    let action_js = if let Some(dest) = to {
        let dest = require_non_empty(dest, "scroll target")?;
        if dest.eq_ignore_ascii_case("top") {
            "window.scrollTo(0, 0);".to_owned()
        } else if dest.eq_ignore_ascii_case("bottom") {
            "var maxY = Math.max(de ? de.scrollHeight : 0, document.body ? document.body.scrollHeight : 0); window.scrollTo(0, maxY);".to_owned()
        } else {
            let dest_js = js_str(dest)?;
            format!(
                "var el = __tetraResolveTarget({dest_js}); el.scrollIntoView({{ behavior: 'auto', block: 'center', inline: 'nearest' }});"
            )
        }
    } else if has_abs {
        let x_expr = x.map_or_else(|| "window.scrollX || 0".to_owned(), |v| v.to_string());
        let y_expr = y.map_or_else(|| "window.scrollY || 0".to_owned(), |v| v.to_string());
        format!("window.scrollTo({x_expr}, {y_expr});")
    } else {
        let dx = delta_x.unwrap_or(0.0);
        let dy = delta_y.unwrap_or(0.0);
        format!("window.scrollBy({dx}, {dy});")
    };

    Ok(format!(
        r#"(function() {{
  try {{
    {RESOLVE_TARGET_JS}
    var de = document.documentElement;
    {action_js}
    return JSON.stringify({{
      ok: true,
      result: {{
        scrollX: Math.round(window.scrollX || 0),
        scrollY: Math.round(window.scrollY || 0),
        scrollWidth: de ? de.scrollWidth : 0,
        scrollHeight: de ? de.scrollHeight : 0
      }}
    }});
  }} catch (err) {{
    return JSON.stringify({{
      ok: false,
      error: err && err.message ? String(err.message) : String(err)
    }});
  }}
}})()"#
    ))
}

pub fn build_eval_script(source: &str) -> Result<String, String> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err("eval script must not be empty".to_owned());
    }
    if source.len() > MAX_EVAL_SCRIPT_BYTES {
        return Err(format!(
            "eval script exceeds {MAX_EVAL_SCRIPT_BYTES} byte limit"
        ));
    }
    let code_js = js_str(source)?;
    Ok(format!(
        r#"(function() {{
  try {{
    var val = (0, eval)({code_js});
    var safe = val === undefined ? null : val;
    try {{
      var encoded = JSON.stringify({{ ok: true, result: safe }});
      if (typeof encoded === 'string') return encoded;
    }} catch (_) {{}}
    return JSON.stringify({{ ok: true, result: String(val) }});
  }} catch (err) {{
    return JSON.stringify({{
      ok: false,
      error: err && err.message ? String(err.message) : String(err)
    }});
  }}
}})()"#
    ))
}

pub fn build_wait_probe_script(
    condition: &str,
    selector: Option<&str>,
    text: Option<&str>,
    url_sub: Option<&str>,
) -> Result<String, String> {
    let check_js = match condition {
        "load" => "document.readyState === 'complete'".to_owned(),
        "selector" => {
            let sel = selector.ok_or_else(|| "condition 'selector' requires selector".to_owned())?;
            let sel = require_non_empty(sel, "selector")?;
            let sel_js = js_str(sel)?;
            format!("!!document.querySelector({sel_js})")
        }
        "text" => {
            let txt = text.ok_or_else(|| "condition 'text' requires text".to_owned())?;
            let txt = require_non_empty(txt, "text")?;
            let txt_js = js_str(txt)?;
            format!("(document.body && (document.body.innerText || '').indexOf({txt_js}) !== -1)")
        }
        "url" => {
            let sub = url_sub.ok_or_else(|| "condition 'url' requires url substring".to_owned())?;
            let sub = require_non_empty(sub, "url")?;
            let sub_js = js_str(sub)?;
            format!("window.location.href.indexOf({sub_js}) !== -1")
        }
        other => {
            return Err(format!(
                "invalid browser wait condition '{other}'; expected load, selector, text, or url"
            ));
        }
    };

    Ok(format!(
        r#"(function() {{
  try {{
    var matched = !!({check_js});
    return JSON.stringify({{
      ok: true,
      result: {{
        matched: matched,
        url: window.location.href || '',
        title: document.title || '',
        readyState: document.readyState || ''
      }}
    }});
  }} catch (err) {{
    return JSON.stringify({{
      ok: false,
      error: err && err.message ? String(err.message) : String(err)
    }});
  }}
}})()"#
    ))
}

pub fn parse_automation_result(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("browser returned an empty automation response".to_owned());
    }
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|e| format!("invalid browser automation response: {e}"))?;
    match value.get("ok").and_then(Value::as_bool) {
        Some(true) => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
        Some(false) => Err(value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("browser automation error")
            .to_owned()),
        None => Err("browser automation response missing 'ok' status".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        MAX_ELEMENTS_LIMIT, MAX_EVAL_SCRIPT_BYTES, MAX_TEXT_BYTES_LIMIT, build_click_script,
        build_eval_script, build_fill_script, build_scroll_script, build_select_script,
        build_snapshot_script, build_type_script, build_wait_probe_script, parse_automation_result,
    };

    #[test]
    fn parses_automation_envelope_states() {
        assert_eq!(
            parse_automation_result(r#"{"ok":true,"result":{"clicked":true}}"#).unwrap(),
            json!({ "clicked": true })
        );
        assert_eq!(
            parse_automation_result(r#"{"ok":true}"#).unwrap(),
            serde_json::Value::Null
        );
        assert_eq!(
            parse_automation_result(r#"{"ok":false,"error":"element stale"}"#).unwrap_err(),
            "element stale"
        );
        assert!(parse_automation_result("").is_err());
        assert!(parse_automation_result("not json").is_err());
        assert!(parse_automation_result(r#"{"result":1}"#).is_err());
    }

    #[test]
    fn snapshot_script_clamps_bounds_and_redacts_passwords() {
        let script = build_snapshot_script(9_999, 999_999);
        assert!(script.contains(&format!("MAX_ELS = {MAX_ELEMENTS_LIMIT}")));
        assert!(script.contains(&format!("MAX_TEXT = {MAX_TEXT_BYTES_LIMIT}")));
        assert!(script.contains("__tetraRefs = Object.create(null)"));
        assert!(script.contains("[password]"));
    }

    #[test]
    fn builds_interaction_scripts_with_escaped_inputs() {
        let click = build_click_script("@e3").unwrap();
        assert!(click.contains(r#"var target = "@e3";"#));
        assert!(build_click_script("  ").is_err());

        let fill = build_fill_script("#email", "a\"b\nc").unwrap();
        assert!(fill.contains(r#"var val = "a\"b\nc";"#));
        assert!(fill.contains("__tetraSetValue(el, val)"));

        let typed = build_type_script("input[name='q']", "rust\n", true).unwrap();
        assert!(typed.contains("sendEnter = true"));
        assert!(typed.contains("requestSubmit"));
        assert!(build_type_script("#q", "", false).is_err());

        let selected = build_select_script("select#env", "Staging").unwrap();
        assert!(selected.contains(r#"var wanted = "Staging";"#));
    }

    #[test]
    fn builds_scroll_eval_and_wait_scripts_safely() {
        let top = build_scroll_script(Some("top"), None, None, None, None).unwrap();
        assert!(top.contains("window.scrollTo(0, 0)"));
        let by = build_scroll_script(None, None, None, Some(10.0), Some(-20.0)).unwrap();
        assert!(by.contains("window.scrollBy(10, -20)"));
        assert!(build_scroll_script(Some("top"), Some(1.0), None, None, None).is_err());
        assert!(build_scroll_script(None, Some(f64::NAN), None, None, None).is_err());

        let eval = build_eval_script("document.title + '\\n\"hi\"'").unwrap();
        assert!(eval.contains("(0, eval)("));
        assert!(build_eval_script("   ").is_err());
        assert!(build_eval_script(&"x".repeat(MAX_EVAL_SCRIPT_BYTES + 1)).is_err());

        let wait_sel = build_wait_probe_script("selector", Some("button.ok"), None, None).unwrap();
        assert!(wait_sel.contains(r#"document.querySelector("button.ok")"#));
        let wait_url = build_wait_probe_script("url", None, None, Some("/home")).unwrap();
        assert!(wait_url.contains(r#"indexOf("/home")"#));
        assert!(build_wait_probe_script("selector", None, None, None).is_err());
        assert!(build_wait_probe_script("bogus", None, None, None).is_err());
    }
}
