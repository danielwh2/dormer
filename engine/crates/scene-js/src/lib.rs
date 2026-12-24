use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct JsEvalOutput {
    pub value: Value,
    pub ops: Vec<Value>,
    pub console: Vec<Value>,
    pub timers_fired: usize,
}

pub trait JsEngine {
    fn seed_document(&mut self, url: &str, title: &str, nodes: &Value, clock_ms: f64) -> Result<(), String>;
    fn eval(&mut self, code: &str, clock_ms: f64) -> Result<JsEvalOutput, String>;
    fn tick(&mut self, clock_ms: f64) -> Result<JsEvalOutput, String>;
    fn dispatch_event(&mut self, key: &str, event_type: &str, detail: &Value, clock_ms: f64) -> Result<JsEvalOutput, String>;
}

#[cfg(feature = "quickjs")]
pub struct QuickJsEngine {
    rt: rquickjs::Runtime,
    ctx: rquickjs::Context,
}

#[cfg(feature = "quickjs")]
const DOM_BOOTSTRAP: &str = r#"
(() => {
  globalThis.__bnkOps = [];
  globalThis.__bnkConsole = [];
  globalThis.__bnkClockMs = 0;
  globalThis.__bnkSeq = 1;
  globalThis.__bnkTimers = [];
  globalThis.__bnkRaf = [];
  globalThis.__bnkListeners = new Map();
  globalThis.__bnkNodes = [];
  globalThis.__bnkTitle = '';
  globalThis.__bnkHref = 'about:blank';
  globalThis.__bnkStorage = new Map();

  const NativeDate = Date;
  function SceneDate(...args) {
    if (!new.target) return new NativeDate(SceneDate.now()).toString();
    return Reflect.construct(NativeDate, args.length ? args : [SceneDate.now()], new.target);
  }
  SceneDate.prototype = NativeDate.prototype;
  SceneDate.prototype.constructor = SceneDate;
  SceneDate.now = () => Math.floor(globalThis.__bnkClockMs);
  SceneDate.parse = NativeDate.parse;
  SceneDate.UTC = NativeDate.UTC;
  globalThis.Date = SceneDate;
  globalThis.performance = { now: () => globalThis.__bnkClockMs };
  let seed = 0x43e2d1a7;
  Math.random = () => {
    seed ^= seed << 13;
    seed ^= seed >>> 17;
    seed ^= seed << 5;
    return (seed >>> 0) / 4294967296;
  };

  // Only compilation may fall back to a statement body. Run the code exactly once.
  globalThis.__bnkEval = source => {
    let fn;
    try { fn = new Function('return (\n' + source + '\n)'); }
    catch (e) {
      if (!(e instanceof SyntaxError)) throw e;
      fn = new Function(source);
    }
    return fn();
  };

  const emitConsole = (level, args) => {
    const text = args.map(a => typeof a === 'object' ? JSON.stringify(a) : String(a)).join(' ').slice(0, 4096);
    if (globalThis.__bnkConsole.length < 200) globalThis.__bnkConsole.push({ level, text });
  };
  globalThis.console = {
    log: (...a) => emitConsole('log', a),
    info: (...a) => emitConsole('info', a),
    warn: (...a) => emitConsole('warn', a),
    error: (...a) => emitConsole('error', a),
    debug: (...a) => emitConsole('debug', a),
  };

  globalThis.setTimeout = (fn, delay = 0) => {
    const id = globalThis.__bnkSeq++;
    globalThis.__bnkTimers.push({ id, fn, at: globalThis.__bnkClockMs + Math.max(0, Number(delay) || 0), interval: null });
    return id;
  };
  globalThis.setInterval = (fn, delay = 0) => {
    const id = globalThis.__bnkSeq++;
    const d = Math.max(1, Number(delay) || 1);
    globalThis.__bnkTimers.push({ id, fn, at: globalThis.__bnkClockMs + d, interval: d });
    return id;
  };
  globalThis.clearTimeout = globalThis.clearInterval = (id) => {
    globalThis.__bnkTimers = globalThis.__bnkTimers.filter(t => t.id !== id);
  };
  globalThis.requestAnimationFrame = (fn) => {
    const id = globalThis.__bnkSeq++;
    globalThis.__bnkRaf.push({ id, fn });
    return id;
  };
  globalThis.cancelAnimationFrame = (id) => {
    globalThis.__bnkRaf = globalThis.__bnkRaf.filter(r => r.id !== id);
  };

  globalThis.localStorage = {
    getItem: k => globalThis.__bnkStorage.has(String(k)) ? globalThis.__bnkStorage.get(String(k)) : null,
    setItem: (k, v) => { globalThis.__bnkStorage.set(String(k), String(v)); },
    removeItem: k => { globalThis.__bnkStorage.delete(String(k)); },
    clear: () => { globalThis.__bnkStorage.clear(); },
  };

  function wrap(meta) {
    if (!meta) return null;
    if (meta.__el) return meta.__el;
    const style = new Proxy({}, {
      set(_, prop, val) {
        const cssProp = String(prop).replace(/[A-Z]/g, m => '-' + m.toLowerCase());
        meta.style = meta.style || {};
        meta.style[cssProp] = String(val);
        globalThis.__bnkOps.push({ op: 'set_style', key: meta.key, prop: cssProp, value: String(val) });
        return true;
      },
      get(_, prop) {
        const cssProp = String(prop).replace(/[A-Z]/g, m => '-' + m.toLowerCase());
        return meta.style?.[cssProp] || '';
      }
    });
    const el = {
      get tagName() { return (meta.tag || 'div').toUpperCase(); },
      get id() { return meta.id || ''; },
      get textContent() { return meta.text || ''; },
      set textContent(v) {
        meta.text = String(v);
        globalThis.__bnkOps.push({ op: 'set_text', key: meta.key, value: meta.text });
      },
      get innerText() { return meta.text || ''; },
      set innerText(v) { this.textContent = v; },
      set innerHTML(v) {
        meta.text = '';
        globalThis.__bnkOps.push({ op: 'set_inner_html', key: meta.key, value: String(v) });
      },
      get value() { return meta.value || ''; },
      set value(v) {
        meta.value = String(v);
        meta.attrs.value = meta.value;
        globalThis.__bnkOps.push({ op: 'set_attr', key: meta.key, name: 'value', value: meta.value });
      },
      get style() { return style; },
      getAttribute: k => meta.attrs?.[String(k).toLowerCase()] ?? null,
      setAttribute: (k, v) => {
        meta.attrs = meta.attrs || {};
        meta.attrs[String(k).toLowerCase()] = String(v);
        if (String(k).toLowerCase() === 'id') meta.id = String(v);
        if (String(k).toLowerCase() === 'value') meta.value = String(v);
        globalThis.__bnkOps.push({ op: 'set_attr', key: meta.key, name: String(k).toLowerCase(), value: String(v) });
      },
      addEventListener: (type, fn) => {
        const list = globalThis.__bnkListeners.get(meta.key + ':' + type) || [];
        list.push(fn);
        globalThis.__bnkListeners.set(meta.key + ':' + type, list);
      },
      getBoundingClientRect: () => ({ ...(meta.box || { x: 0, y: 0, width: 0, height: 0 }), left: meta.box?.x || 0, top: meta.box?.y || 0 }),
      click: () => { globalThis.__bnkDispatch(meta.key, 'click', { isTrusted: false }); },
      focus: () => {},
    };
    meta.__el = el;
    return el;
  }

  function matches(meta, sel) {
    if (!sel) return false;
    sel = sel.trim();
    if (sel.startsWith('#')) return meta.id === sel.slice(1);
    if (sel.startsWith('.')) return (meta.attrs?.class || '').split(/\s+/).includes(sel.slice(1));
    return meta.tag === sel.toLowerCase();
  }

  globalThis.location = { get href() { return globalThis.__bnkHref; } };
  globalThis.document = {
    get title() { return globalThis.__bnkTitle; },
    set title(v) { globalThis.__bnkTitle = String(v); globalThis.__bnkOps.push({ op: 'set_title', value: String(v) }); },
    get body() { return wrap(globalThis.__bnkNodes.find(n => n.tag === 'body')); },
    get documentElement() { return wrap(globalThis.__bnkNodes.find(n => n.tag === 'html')); },
    getElementById: id => wrap(globalThis.__bnkNodes.find(n => n.id === id)),
    querySelector: sel => wrap(globalThis.__bnkNodes.find(n => matches(n, sel))),
    querySelectorAll: sel => globalThis.__bnkNodes.filter(n => matches(n, sel)).map(wrap),
    createElement: tag => {
      const key = 'dyn_' + (globalThis.__bnkSeq++);
      const meta = { key, tag: String(tag).toLowerCase(), id: '', text: '', attrs: {} };
      globalThis.__bnkNodes.push(meta);
      return wrap(meta);
    },
    addEventListener: (type, fn) => {
      const list = globalThis.__bnkListeners.get('document:' + type) || [];
      list.push(fn);
      globalThis.__bnkListeners.set('document:' + type, list);
    },
  };
  globalThis.window = globalThis;
  globalThis.addEventListener = (type, fn) => globalThis.document.addEventListener(type, fn);

  globalThis.__bnkSeed = (url, title, nodes, clockMs) => {
    globalThis.__bnkHref = url;
    globalThis.__bnkTitle = title;
    globalThis.__bnkClockMs = clockMs;
    const oldByKey = new Map(globalThis.__bnkNodes.map(n => [n.key, n]));
    globalThis.__bnkNodes = nodes.map(n => {
      n.value = n.attrs?.value ?? n.value ?? '';
      return Object.assign(oldByKey.get(n.key) || {}, n);
    });
  };

  globalThis.__bnkDispatch = (key, type, detail) => {
    const meta = globalThis.__bnkNodes.find(n => n.key === key);
    if (!meta) throw Error('Stale event target');
    const ev = { type, isTrusted: !!detail?.isTrusted, detail, data: detail?.data, target: wrap(meta), preventDefault() {}, stopPropagation() {} };
    if (type === 'input') ev.target.value = detail.value;
    const handlers = globalThis.__bnkListeners.get(key + ':' + type) || [];
    for (const fn of handlers) fn.call(ev.target, ev);
    const handler = meta.attrs?.['on' + type];
    if (handler) {
      const fn = new Function('event', handler);
      fn.call(ev.target, ev);
    }
    const winHandlers = globalThis.__bnkListeners.get('document:' + type) || [];
    for (const fn of winHandlers) fn.call(globalThis, ev);
    if (type === 'input') globalThis.__bnkDispatch(key, 'change', { isTrusted: ev.isTrusted });
  };

  globalThis.__bnkTick = (nowMs) => {
    let fired = 0;
    for (;;) {
      const timers = globalThis.__bnkTimers;
      let next = -1;
      for (let i = 0; i < timers.length; i++) {
        if (timers[i].at <= nowMs && (next < 0 || timers[i].at < timers[next].at ||
            (timers[i].at === timers[next].at && timers[i].id < timers[next].id))) next = i;
      }
      if (next < 0) break;
      if (++fired > 10000) throw RangeError('Timer budget exceeded');
      const t = timers[next];
      globalThis.__bnkClockMs = t.at;
      if (t.interval == null) timers.splice(next, 1);
      else t.at += t.interval;
      t.fn();
    }
    globalThis.__bnkClockMs = nowMs;
    const rafs = globalThis.__bnkRaf.splice(0);
    for (const r of rafs) {
      fired++;
      r.fn(nowMs);
    }
    return fired;
  };

  globalThis.__bnkDrain = (value, fired) => {
    const ops = globalThis.__bnkOps.splice(0);
    const console = globalThis.__bnkConsole.splice(0);
    return JSON.stringify({ value: value === undefined ? null : value, ops, console, timers_fired: fired || 0 });
  };
})();
"#;

#[cfg(feature = "quickjs")]
impl QuickJsEngine {
    pub fn new() -> Result<Self, String> {
        let rt = rquickjs::Runtime::new().map_err(|e| format!("quickjs runtime: {e}"))?;
        rt.set_memory_limit(32 * 1024 * 1024);
        rt.set_max_stack_size(512 * 1024);
        let ctx = rquickjs::Context::full(&rt).map_err(|e| format!("quickjs context: {e}"))?;
        ctx.with(|c| {
            c.eval::<(), _>(DOM_BOOTSTRAP).map_err(|e| format!("quickjs bootstrap: {e}"))
        })?;
        Ok(Self { rt, ctx })
    }

    fn arm_interrupt(&self) {
        let start = std::time::Instant::now();
        self.rt.set_interrupt_handler(Some(Box::new(move || start.elapsed() >= std::time::Duration::from_millis(100))));
    }

    fn run_drain(&self, script: &str, tick: bool) -> Result<JsEvalOutput, String> {
        self.arm_interrupt();
        self.ctx.with(|c| {
            let js_error = |e: rquickjs::Error| {
                if e.is_exception() {
                    let exception = c.catch();
                    if let Some(message) = exception.as_exception().and_then(|e| e.message()) {
                        return format!("js error: {}", message.chars().take(256).collect::<String>());
                    }
                }
                format!("js error: {e}")
            };
            c.eval::<(), _>("__bnkOps = []; __bnkConsole = []").map_err(js_error)?;
            let value: rquickjs::Value = c.eval(script).map_err(js_error)?;
            c.drain_jobs().map_err(|e| format!("js microtask: {e}"))?;
            let value = if let Some(promise) = value.as_promise() {
                promise.finish::<rquickjs::Value>().map_err(js_error)?
            } else { value };
            let drain: rquickjs::Function = c.globals().get("__bnkDrain").map_err(js_error)?;
            let json_str: String = if tick {
                drain.call((rquickjs::Null, value))
            } else {
                drain.call((value, 0))
            }.map_err(js_error)?;
            if json_str.len() > 4 * 1024 * 1024 { return Err("JavaScript output exceeds 4 MiB".into()); }
            let parsed: Value = serde_json::from_str(&json_str).map_err(|e| format!("js json: {e}"))?;
            Ok(JsEvalOutput {
                value: parsed.get("value").cloned().unwrap_or(Value::Null),
                ops: parsed.get("ops").and_then(|v| v.as_array()).cloned().unwrap_or_default(),
                console: parsed.get("console").and_then(|v| v.as_array()).cloned().unwrap_or_default(),
                timers_fired: parsed.get("timers_fired").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            })
        })
    }
}

#[cfg(feature = "quickjs")]
impl JsEngine for QuickJsEngine {
    fn seed_document(&mut self, url: &str, title: &str, nodes: &Value, clock_ms: f64) -> Result<(), String> {
        let u = serde_json::to_string(url).unwrap_or_else(|_| "\"\"".into());
        let t = serde_json::to_string(title).unwrap_or_else(|_| "\"\"".into());
        let n = serde_json::to_string(nodes).unwrap_or_else(|_| "[]".into());
        let code = format!("globalThis.__bnkSeed({u}, {t}, {n}, {clock_ms});");
        self.arm_interrupt();
        self.ctx.with(|c| c.eval::<(), _>(code.as_str()).map_err(|e| format!("js seed: {e}")))
    }

    fn eval(&mut self, code: &str, clock_ms: f64) -> Result<JsEvalOutput, String> {
        let code = serde_json::to_string(code).map_err(|e| e.to_string())?;
        self.run_drain(&format!("globalThis.__bnkClockMs = {clock_ms}; __bnkEval({code})"), false)
    }

    fn tick(&mut self, clock_ms: f64) -> Result<JsEvalOutput, String> {
        self.run_drain(&format!("globalThis.__bnkTick({clock_ms})"), true)
    }

    fn dispatch_event(&mut self, key: &str, event_type: &str, detail: &Value, clock_ms: f64) -> Result<JsEvalOutput, String> {
        let k = serde_json::to_string(key).unwrap_or_else(|_| "\"\"".into());
        let ev = serde_json::to_string(event_type).unwrap_or_else(|_| "\"\"".into());
        let d = serde_json::to_string(detail).unwrap_or_else(|_| "{}".into());
        let code = format!("globalThis.__bnkClockMs = {clock_ms}; globalThis.__bnkDispatch({k}, {ev}, {d}); true");
        self.run_drain(&code, false)
    }
}

pub fn make_engine() -> Result<Box<dyn JsEngine>, String> {
    #[cfg(feature = "quickjs")]
    {
        Ok(Box::new(QuickJsEngine::new()?))
    }
    #[cfg(not(feature = "quickjs"))]
    {
        Err("No JS engine feature enabled".into())
    }
}

pub fn noop_output() -> JsEvalOutput {
    JsEvalOutput { value: json!(null), ops: Vec::new(), console: Vec::new(), timers_fired: 0 }
}

#[cfg(all(test, feature = "quickjs"))]
mod tests {
    use super::*;

    #[test]
    fn interrupts_runaway_code_and_bounds_the_heap() {
        let mut js = make_engine().unwrap();
        assert!(js.eval("for (;;) {}", 0.0).is_err());
        assert!(js.eval("new ArrayBuffer(64 * 1024 * 1024)", 0.0).is_err());
        assert_eq!(js.eval("Promise.resolve(42)", 0.0).unwrap().value, 42);
        js.eval("setTimeout(() => { while (true) {} }, 0)", 0.0).unwrap();
        assert!(js.tick(1.0).is_err());
    }

    #[test]
    fn exceptions_do_not_repeat_side_effects_or_leak_dom_ops() {
        let mut js = make_engine().unwrap();
        js.eval("globalThis.calls = 0", 0.0).unwrap();
        assert!(js.eval("(() => { calls++; document.title = 'bad'; throw Error('bad') })()", 1.0).is_err());
        let after = js.eval("calls", 2.0).unwrap();
        assert_eq!(after.value, 1);
        assert!(after.ops.is_empty());
    }

    #[test]
    fn date_random_and_intervals_replay_identically() {
        let sequence = || {
            let mut js = make_engine().unwrap();
            js.eval("globalThis.times = []; setInterval(() => times.push(+new Date()), 10)", 0.0).unwrap();
            assert_eq!(js.tick(35.0).unwrap().timers_fired, 3);
            js.eval("[times, Date.now(), +new Date(), Math.random()]", 35.0).unwrap().value
        };
        let result = sequence();
        assert_eq!(result[0], json!([10, 20, 30]));
        assert_eq!(result[1], 35);
        assert_eq!(result[2], 35);
        assert_eq!(result, sequence());
    }

    #[test]
    fn quickjs_deterministic_clock_timers_and_dom_ops() {
        let mut js = make_engine().unwrap();
        let nodes = json!([{ "key": "#cta", "tag": "button", "id": "cta", "text": "Run", "attrs": { "onclick": "this.textContent = event.isTrusted ? 'Done' : 'Untrusted'" } }]);
        js.seed_document("http://local/", "Test", &nodes, 100.0).unwrap();
        let now = js.eval("Date.now()", 100.0).unwrap();
        assert_eq!(now.value, json!(100));
        js.eval("setTimeout(() => { console.log('ticked'); document.getElementById('cta').style.color = '#fff'; }, 50)", 100.0).unwrap();
        let early = js.tick(120.0).unwrap();
        assert_eq!(early.timers_fired, 0);
        let fired = js.tick(150.0).unwrap();
        assert_eq!(fired.timers_fired, 1);
        assert_eq!(fired.ops[0]["op"], "set_style");
        assert_eq!(fired.console[0]["text"], "ticked");
        let clicked = js.dispatch_event("#cta", "click", &json!({ "isTrusted": true }), 150.0).unwrap();
        assert_eq!(clicked.ops[0]["value"], "Done");
    }
}
