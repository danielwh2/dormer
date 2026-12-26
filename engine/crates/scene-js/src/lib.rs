use serde_json::{json, Value};
#[cfg(feature = "quickjs")]
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

#[cfg(feature = "quickjs")]
const JS_BUDGET: Duration = Duration::from_millis(100);
#[cfg(feature = "quickjs")]
const MODULE_INIT_BUDGET: Duration = Duration::from_millis(500);

#[cfg(feature = "quickjs")]
mod modules;

#[cfg(all(feature = "javascriptcore", target_os = "macos"))]
mod jsc;
#[cfg(all(feature = "javascriptcore", target_os = "macos"))]
pub use jsc::javascriptcore;

#[cfg(feature = "quickjs")]
fn parse_output(json_str: &str) -> Result<JsEvalOutput, String> {
    if json_str.len() > 4 * 1024 * 1024 {
        return Err("JavaScript output exceeds 4 MiB".into());
    }
    let parsed: Value = serde_json::from_str(json_str).map_err(|e| format!("js json: {e}"))?;
    Ok(JsEvalOutput {
        next_timer_ms: parsed.get("next_timer_ms").and_then(Value::as_f64),
        value: parsed.get("value").cloned().unwrap_or(Value::Null),
        ops: parsed
            .get("ops")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default(),
        console: parsed
            .get("console")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default(),
        timers_fired: parsed
            .get("timers_fired")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize,
    })
}

/// The value of an eval whose promise is still pending once microtasks drain.
pub const PENDING_PROMISE: &str = r#"{"promise":"pending"}"#;

#[derive(Debug, Clone)]
pub struct JsEvalOutput {
    pub value: Value,
    pub ops: Vec<Value>,
    pub console: Vec<Value>,
    pub timers_fired: usize,
    pub next_timer_ms: Option<f64>,
}

/// Selector, plus the script's uncommitted tree as JSON rows of parent index, tag and attributes.
/// Returns node IDs, or row numbers when a tree was passed.
pub type SelectNodes = Box<dyn Fn(String, Option<String>) -> Option<Vec<usize>>>;
/// Context tag and markup to JSON children: text, or [tag, attributes, children].
pub type ParseHtml = Box<dyn Fn(String, String) -> Option<String>>;
/// Node ID to the text of a style or script element.
pub type ReadText = Box<dyn Fn(usize) -> Option<String>>;
pub type LoadModule = Box<dyn Fn(&str, &str) -> Result<(String, String), String>>;

pub trait JsEngine {
    fn uses_os_random(&self) -> bool;
    fn supports_modules(&self) -> bool {
        true
    }
    fn bind_module_loader(&mut self, load: LoadModule) -> Result<(), String>;
    fn module(&mut self, url: &str, code: &str, clock_ms: f64) -> Result<JsEvalOutput, String>;
    fn bind_selector(&mut self, select: SelectNodes) -> Result<(), String>;
    fn bind_parser(&mut self, parse: ParseHtml) -> Result<(), String>;
    fn bind_text(&mut self, read: ReadText) -> Result<(), String>;
    fn seed_document(
        &mut self,
        url: &str,
        title: &str,
        nodes: &Value,
        clock_ms: f64,
    ) -> Result<(), String>;
    fn script(&mut self, source: &str, clock_ms: f64) -> Result<JsEvalOutput, String>;
    fn eval(&mut self, code: &str, clock_ms: f64) -> Result<JsEvalOutput, String>;
    fn tick(&mut self, clock_ms: f64) -> Result<JsEvalOutput, String>;
    fn tick_timers(&mut self, clock_ms: f64) -> Result<JsEvalOutput, String>;
    fn dispatch_event(
        &mut self,
        key: &str,
        event_type: &str,
        detail: &Value,
        clock_ms: f64,
    ) -> Result<JsEvalOutput, String>;
}

#[cfg(feature = "quickjs")]
pub struct QuickJsEngine {
    rt: rquickjs::Runtime,
    ctx: rquickjs::Context,
    rooted: bool,
    started_modules: bool,
    imports: Option<modules::Sources>,
    used_random: Rc<Cell<bool>>,
    budget: Rc<Budget>,
}

#[cfg(feature = "quickjs")]
struct Budget {
    interrupt: Cell<Instant>,
    hard_stop: Cell<Instant>,
    boot_cpu_stop: Cell<Option<Duration>>,
}

#[cfg(feature = "quickjs")]
impl Budget {
    fn thread_cpu() -> Option<Duration> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let mut time = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // The OS fills a writable timespec for the thread running this VM.
            if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) } == 0 {
                return Some(Duration::new(time.tv_sec as u64, time.tv_nsec as u32));
            }
        }
        None
    }

    // Consult the CPU clock only when the wall deadline expires. A background
    // thread can be descheduled during startup, but the graph still has a hard stop.
    fn expired(&self) -> bool {
        let now = Instant::now();
        if now < self.interrupt.get() {
            return false;
        }
        if now < self.hard_stop.get() {
            if let Some(left) = self
                .boot_cpu_stop
                .get()
                .and_then(|stop| stop.checked_sub(Self::thread_cpu()?))
            {
                self.interrupt.set((now + left).min(self.hard_stop.get()));
                return left.is_zero();
            }
        }
        true
    }

    fn start(&self, module: bool) {
        self.boot_cpu_stop.set(None);
        let stop = Instant::now()
            + if module {
                Duration::from_secs(2)
            } else {
                JS_BUDGET
            };
        self.hard_stop.set(stop);
        self.interrupt.set(stop);
    }

    // Static and dynamic imports may load nested dependencies. Pause only the
    // script clock. The hard stop for the whole graph can never move.
    fn loading<T>(&self, load: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let stop = self.hard_stop.get();
        let deadline = self.interrupt.replace(stop);
        let cpu = self.boot_cpu_stop.take();
        let before = cpu.and_then(|_| Self::thread_cpu());
        let result = load();
        self.boot_cpu_stop.set(cpu.map(|limit| {
            let spent = before
                .zip(Self::thread_cpu())
                .map_or(Duration::ZERO, |(a, b)| b.saturating_sub(a));
            limit + spent
        }));
        self.interrupt.set((deadline + start.elapsed()).min(stop));
        result
    }
}

#[cfg(feature = "quickjs")]
const DOM_BOOTSTRAP: &str = concat!(include_str!("url.js"), "\n", include_str!("dom.js"));

// URL parsing is a pure operation. Resource access goes through the host's
// independent descriptor-based loader, including after resolving a URL here.
#[cfg(feature = "quickjs")]
fn parse_url(input: String, base: Option<String>) -> Option<String> {
    use url::{Position, Url};
    if input.len() > 8192 || base.as_ref().is_some_and(|s| s.len() > 8192) {
        return None;
    }
    let base = base.as_deref().map(Url::parse).transpose().ok()?;
    let url = Url::options().base_url(base.as_ref()).parse(&input).ok()?;
    if url.as_str().len() > 8192 {
        return None;
    }
    Some(
        json!({
            "href":url.as_str(), "origin":url.origin().ascii_serialization(),
            "protocol":format!("{}:",url.scheme()), "username":url.username(),
            "password":url.password().unwrap_or_default(),
            "host":&url[Position::BeforeHost..Position::AfterPort],
            "hostname":url.host_str().unwrap_or_default(),
            "port":url.port().map(|v|v.to_string()).unwrap_or_default(),
            "pathname":url.path(), "search":&url[Position::AfterPath..Position::AfterQuery],
            "hash":&url[Position::AfterQuery..]
        })
        .to_string(),
    )
}

#[cfg(feature = "quickjs")]
fn parse_params(input: String) -> Option<String> {
    if input.len() > 8192 {
        return None;
    }
    let pairs: Vec<_> = url::form_urlencoded::parse(input.as_bytes()).collect();
    serde_json::to_string(&pairs).ok()
}

#[cfg(feature = "quickjs")]
fn grapheme_widths(input: String) -> Option<Vec<usize>> {
    use unicode_segmentation::UnicodeSegmentation;
    if input.len() > 256 * 1024 {
        return None;
    }
    Some(
        input
            .graphemes(true)
            .map(|s| s.encode_utf16().count())
            .collect(),
    )
}

#[cfg(feature = "quickjs")]
fn parse_locale(tag: String) -> Option<String> {
    if tag.len() > 255 || tag.contains('_') {
        return None;
    }
    let locale = icu_locale_core::Locale::try_from_str(&tag).ok()?;
    Some(
        json!({
            "tag":locale.to_string(), "baseName":locale.id.to_string(),
            "language":locale.id.language.to_string(),
            "script":locale.id.script.map(|v|v.to_string()),
            "region":locale.id.region.map(|v|v.to_string()),
        })
        .to_string(),
    )
}

#[cfg(all(feature = "quickjs", target_os = "macos"))]
fn display_name(locale: String, kind: String, value: String) -> Option<String> {
    use core_foundation::{
        base::{CFType, TCFType},
        string::CFString,
    };
    use core_foundation_sys::locale::*;
    if locale.len() > 255 || value.len() > 255 {
        return None;
    }
    let locale = CFString::new(&locale);
    let value = CFString::new(&value);
    // SAFETY: The two arguments are live CFStrings. Each non-null create/copy
    // result is owned by one Core Foundation wrapper until it drops.
    unsafe {
        let key = match kind.as_str() {
            "language" => kCFLocaleLanguageCode,
            "region" => kCFLocaleCountryCode,
            "script" => kCFLocaleScriptCode,
            "currency" => kCFLocaleCurrencyCode,
            _ => return None,
        };
        let raw = CFLocaleCreate(std::ptr::null(), locale.as_concrete_TypeRef());
        if raw.is_null() {
            return None;
        }
        let _owner = CFType::wrap_under_create_rule(raw.cast());
        let name = CFLocaleCopyDisplayNameForPropertyValue(raw, key, value.as_concrete_TypeRef());
        if name.is_null() {
            return None;
        }
        Some(CFString::wrap_under_create_rule(name).to_string())
    }
}

#[cfg(feature = "quickjs")]
fn encode_utf8(
    ctx: rquickjs::Ctx<'_>,
    text: String,
) -> rquickjs::Result<rquickjs::TypedArray<'_, u8>> {
    rquickjs::TypedArray::new_copy(ctx, text.as_bytes())
}

#[cfg(feature = "quickjs")]
fn decode_utf8(view: rquickjs::TypedArray<'_, u8>, fatal: bool) -> Option<String> {
    // SAFETY: no JS runs while this borrow is live. Only owned text leaves the callback.
    let bytes = unsafe { view.as_bytes() }?;
    if fatal {
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    } else {
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
}

#[cfg(feature = "quickjs")]
fn source_location(stack: &str) -> Option<String> {
    // Keep coordinates only, never the full stack, local paths or source snippets.
    stack.lines().find_map(|frame| {
        let (file, column) = frame.trim_end_matches(')').rsplit_once(':')?;
        let (file, line) = file.rsplit_once(':')?;
        let file = file.rsplit(['/', '(', ' ']).next()?;
        if file.is_empty()
            || file.len() > 128
            || !file
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-#<>".contains(&b))
        {
            return None;
        }
        Some(format!(
            " at {file}:{}:{}",
            line.parse::<u32>().ok()?,
            column.parse::<u32>().ok()?
        ))
    })
}

#[cfg(feature = "quickjs")]
fn describe_error(c: &rquickjs::Ctx<'_>, e: rquickjs::Error) -> String {
    if e.is_exception() {
        let exception = c.catch();
        if let Some(error) = exception.as_exception() {
            let message = error.message().unwrap_or_else(|| e.to_string());
            let location = error
                .stack()
                .as_deref()
                .and_then(source_location)
                .unwrap_or_default();
            return format!(
                "js error: {}{location}",
                message.chars().take(256).collect::<String>()
            );
        }
        if let Some(message) = exception.as_string().and_then(|s| s.to_string().ok()) {
            return format!(
                "js error: {}",
                message.chars().take(256).collect::<String>()
            );
        }
        return format!("js error: threw {:?}", exception.type_of());
    }
    format!("js error: {e}")
}

#[cfg(feature = "quickjs")]
impl QuickJsEngine {
    pub fn new() -> Result<Self, String> {
        let rt = rquickjs::Runtime::new().map_err(|e| format!("quickjs runtime: {e}"))?;
        rt.set_memory_limit(32 * 1024 * 1024);
        rt.set_max_stack_size(1024 * 1024);
        let ctx = rquickjs::Context::full(&rt).map_err(|e| format!("quickjs context: {e}"))?;
        let used_random = Rc::new(Cell::new(false));
        ctx.with(|c| {
            use rquickjs::function::Func;
            #[cfg(target_os = "macos")]
            c.globals()
                .set("__dormerDisplayName", Func::from(display_name))
                .map_err(|e| e.to_string())?;
            c.globals()
                .set("__dormerLocale", Func::from(parse_locale))
                .map_err(|e| e.to_string())?;
            c.globals()
                .set(
                    "__dormerLocation",
                    Func::from(|stack: String| source_location(&stack).unwrap_or_default()),
                )
                .map_err(|e| e.to_string())?;
            c.globals()
                .set("__dormerGraphemes", Func::from(grapheme_widths))
                .map_err(|e| e.to_string())?;
            c.globals()
                .set("__dormerURL", Func::from(parse_url))
                .map_err(|e| e.to_string())?;
            c.globals()
                .set("__dormerParams", Func::from(parse_params))
                .map_err(|e| e.to_string())?;
            let used = used_random.clone();
            c.globals()
                .set(
                    "__dormerRandom",
                    Func::from(move |len: u32| {
                        if len > 65536 {
                            return None;
                        }
                        let mut bytes = vec![0u8; len as usize];
                        getrandom::fill(&mut bytes).ok()?;
                        if len > 0 {
                            used.set(true);
                        }
                        Some(bytes)
                    }),
                )
                .map_err(|e| e.to_string())?;
            c.globals()
                .set("__dormerEncode", Func::from(encode_utf8))
                .map_err(|e| e.to_string())?;
            c.globals()
                .set("__dormerDecode", Func::from(decode_utf8))
                .map_err(|e| e.to_string())?;
            c.eval::<(), _>(DOM_BOOTSTRAP)
                .map_err(|e| format!("quickjs bootstrap: {e}"))
        })?;
        rt.set_host_promise_rejection_tracker(Some(Box::new(|ctx, promise, reason, handled| {
            let result = ctx
                .globals()
                .get::<_, rquickjs::Function>("__dormerTrackRejection")
                .and_then(|track| track.call::<_, ()>((promise, reason, handled)));
            if result.is_err() {
                ctx.catch();
            }
        })));
        let budget = Rc::new(Budget {
            interrupt: Cell::new(Instant::now()),
            hard_stop: Cell::new(Instant::now()),
            boot_cpu_stop: Cell::new(None),
        });
        let timer = budget.clone();
        rt.set_interrupt_handler(Some(Box::new(move || timer.expired())));
        Ok(Self {
            rt,
            ctx,
            rooted: false,
            started_modules: false,
            imports: None,
            used_random,
            budget,
        })
    }

    fn execute(
        &self,
        script: &str,
        clock_ms: f64,
        tick: bool,
        module: Option<&str>,
    ) -> Result<JsEvalOutput, String> {
        let boot = self.rooted
            && !self.started_modules
            && module.is_some_and(|url| url.starts_with("kit://app/"));
        let execution = if boot { MODULE_INIT_BUDGET } else { JS_BUDGET };
        self.budget.start(module.is_some());
        let result = self.ctx.with(|c| {
            let js_error = |error| describe_error(&c, error);
            c.eval::<(), _>("globalThis.__dormerBegin()")
                .map_err(js_error)?;
            // Keep the directive prologue of classic scripts at byte zero.
            c.globals()
                .set("__dormerClockMs", clock_ms)
                .map_err(js_error)?;
            let value: rquickjs::Value = if let Some(url) = module {
                let entry = modules::declare(&c, url, script).map_err(js_error)?;
                if Instant::now() >= self.budget.hard_stop.get() {
                    return Err("Module compilation timed out".into());
                }
                // Compiling the trusted local dependency graph has its own budget.
                self.budget
                    .interrupt
                    .set((Instant::now() + execution).min(self.budget.hard_stop.get()));
                if boot {
                    self.budget
                        .boot_cpu_stop
                        .set(Budget::thread_cpu().map(|time| time + execution));
                }
                entry.eval().map_err(js_error)?.1.into_value()
            } else {
                // Classic scripts are not strict unless they say so. Modules always are.
                let mut loose = rquickjs::context::EvalOptions::default();
                loose.strict = false;
                c.eval_with_options(script, loose).map_err(js_error)?
            };
            c.drain_jobs().map_err(|e| format!("js microtask: {e}"))?;
            let value = if let Some(promise) = value.as_promise() {
                // Timers advance only between calls. Commit this turn and mark the promise.
                if module.is_none()
                    && matches!(promise.state(), rquickjs::promise::PromiseState::Pending)
                {
                    c.json_parse(PENDING_PROMISE).map_err(js_error)?
                } else {
                    promise.finish::<rquickjs::Value>().map_err(js_error)?
                }
            } else {
                value
            };
            let drain: rquickjs::Function = c.globals().get("__dormerDrain").map_err(js_error)?;
            let json_str: String = if tick {
                drain.call((rquickjs::Null, value))
            } else {
                drain.call((value, 0))
            }
            .map_err(js_error)?;
            parse_output(&json_str)
        });
        if module.is_some() && Instant::now() >= self.budget.hard_stop.get() {
            return Err("Module graph exceeded 2 seconds".into());
        }
        result.map_err(|error: String| {
            let heap = self.rt.memory_usage();
            if error.contains("out of memory")
                || (error == "js error: threw Null" && heap.malloc_limit - heap.malloc_size < 65536)
            {
                format!(
                    "QuickJS out of memory ({} MiB heap limit)",
                    heap.malloc_limit / (1024 * 1024)
                )
            } else if self.budget.expired() {
                format!(
                    "QuickJS execution exceeded {} ms ({error})",
                    execution.as_millis()
                )
            } else if heap.malloc_size >= heap.malloc_limit * 9 / 10 {
                format!(
                    "{error} (QuickJS heap {}/{} bytes)",
                    heap.malloc_size, heap.malloc_limit
                )
            } else {
                error
            }
        })
    }
}

#[cfg(feature = "quickjs")]
impl JsEngine for QuickJsEngine {
    fn uses_os_random(&self) -> bool {
        self.used_random.get()
    }

    fn bind_module_loader(&mut self, load: LoadModule) -> Result<(), String> {
        self.imports = Some(modules::bind(&self.rt, load, self.budget.clone()));
        self.rooted = true;
        Ok(())
    }

    fn module(&mut self, url: &str, code: &str, clock_ms: f64) -> Result<JsEvalOutput, String> {
        // An import already evaluated this URL. Browsers run each module once.
        if self
            .imports
            .as_ref()
            .is_some_and(|imports| matches!(imports.borrow().get(url), Some(None)))
        {
            return self.script("", clock_ms);
        }
        if self.rooted && url.starts_with("kit://app/") {
            self.rt.set_memory_limit(64 * 1024 * 1024);
        }
        let result = self.execute(code, clock_ms, false, Some(url));
        self.rt.run_gc();
        self.started_modules = true;
        result
    }

    fn bind_selector(&mut self, select: SelectNodes) -> Result<(), String> {
        self.ctx.with(|c| {
            let query = rquickjs::Function::new(c.clone(), select).map_err(|e| e.to_string())?;
            c.globals()
                .set("__dormerSelect", query)
                .map_err(|e| e.to_string())
        })
    }

    fn bind_parser(&mut self, parse: ParseHtml) -> Result<(), String> {
        self.ctx.with(|c| {
            let parse = rquickjs::Function::new(c.clone(), parse).map_err(|e| e.to_string())?;
            c.globals()
                .set("__dormerParse", parse)
                .map_err(|e| e.to_string())
        })
    }

    fn bind_text(&mut self, read: ReadText) -> Result<(), String> {
        self.ctx.with(|c| {
            let read = rquickjs::Function::new(c.clone(), read).map_err(|e| e.to_string())?;
            c.globals()
                .set("__dormerText", read)
                .map_err(|e| e.to_string())
        })
    }

    fn script(&mut self, source: &str, clock_ms: f64) -> Result<JsEvalOutput, String> {
        self.execute(&format!("{source}\n;void 0"), clock_ms, false, None)
    }

    fn seed_document(
        &mut self,
        url: &str,
        title: &str,
        nodes: &Value,
        clock_ms: f64,
    ) -> Result<(), String> {
        let bytes = serde_json::to_vec(nodes).map_err(|e| e.to_string())?;
        self.budget.start(false);
        let result = self.ctx.with(|c| {
            let js_error = |error| describe_error(&c, error);
            let nodes = c
                .json_parse(bytes)
                .map_err(js_error)
                .map_err(|e| format!("metadata parse: {e}"))?;
            let seed: rquickjs::Function = c.globals().get("__dormerSeed").map_err(js_error)?;
            seed.call((url, title, nodes, clock_ms)).map_err(js_error)
        });
        result.map_err(|error| {
            let heap = self.rt.memory_usage();
            format!(
                "{error} while seeding {} nodes ({} / {} bytes)",
                nodes.as_array().map_or(0, Vec::len),
                heap.malloc_size,
                heap.malloc_limit
            )
        })
    }

    fn eval(&mut self, code: &str, clock_ms: f64) -> Result<JsEvalOutput, String> {
        self.execute(
            &format!("__dormerEval({})", json!(code)),
            clock_ms,
            false,
            None,
        )
    }

    fn tick(&mut self, clock_ms: f64) -> Result<JsEvalOutput, String> {
        self.execute("__dormerTick(__dormerClockMs)", clock_ms, true, None)
    }

    fn tick_timers(&mut self, clock_ms: f64) -> Result<JsEvalOutput, String> {
        self.execute("__dormerTick(__dormerClockMs, false)", clock_ms, true, None)
    }

    fn dispatch_event(
        &mut self,
        key: &str,
        event_type: &str,
        detail: &Value,
        clock_ms: f64,
    ) -> Result<JsEvalOutput, String> {
        let code = format!(
            "__dormerDispatch(...{}); true",
            json!([key, event_type, detail])
        );
        self.execute(&code, clock_ms, false, None)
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
    JsEvalOutput {
        value: json!(null),
        ops: Vec::new(),
        console: Vec::new(),
        timers_fired: 0,
        next_timer_ms: None,
    }
}

#[cfg(all(test, feature = "quickjs"))]
mod tests {
    use super::*;

    #[test]
    fn distinct_imports_hit_the_source_limit_without_poisoning_the_vm() {
        let mut js = make_engine().unwrap();
        js.bind_module_loader(Box::new(|_, name| {
            let url = if name == "./extra" {
                "kit://app/extra.js"
            } else {
                "kit://app/shared.js"
            };
            let mut code = " ".repeat(3 * 1024 * 1024);
            code.push_str("globalThis.evaluations = (globalThis.evaluations || 0) + 1;");
            Ok((url.into(), code))
        }))
        .unwrap();
        js.module(
            "kit://app/entry.js",
            "import './shared'; import './alias';",
            0.0,
        )
        .unwrap();
        let error = js
            .module("kit://app/later.js", "import './extra';", 0.0)
            .unwrap_err();
        assert!(error.contains("6 MiB"), "{error}");
        assert_eq!(js.eval("evaluations", 0.0).unwrap().value, 1);
    }

    #[test]
    fn prepend_keeps_prior_siblings_in_order() {
        let mut js = make_engine().unwrap();
        js.seed_document(
            "about:blank",
            "",
            &json!([
                {"tag":"body","key":"body","domId":1,"children":[2]},
                {"tag":"main","id":"root","key":"#root","domId":2,"parentId":1,"children":["App"]}
            ]),
            0.0,
        )
        .unwrap();
        let out = js
            .script(
                "document.body.prepend('First', document.createElement('div'))",
                0.0,
            )
            .unwrap();
        assert_eq!(
            out.ops[0]["value"],
            json!(["First", ["div", {}, [], null], ["main", {"id":"root"}, ["App"], 2]])
        );
    }

    #[test]
    fn structured_clone_keeps_cycles_and_shared_views_but_isolates_buffers() {
        let mut js = make_engine().unwrap();
        let result = js.eval("(() => {
            const bytes = new Uint8Array([4,5]);
            const before = {bytes, values:new Map([['v',bytes]])};
            before.self = before;
            const clone = structuredClone(before);
            clone.bytes[0] = 6;
            return [clone.self===clone, clone.values.get('v')===clone.bytes, bytes[0], clone.bytes[0]];
        })()",0.0).unwrap();
        assert_eq!(result.value, json!([true, true, 4, 6]));
        assert!(js.eval("structuredClone(() => {})", 0.0).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_display_names_resolve_language_and_region() {
        let mut js = make_engine().unwrap();
        let labels = js.eval("[new Intl.DisplayNames(['en'],{type:'language'}).of('en'),new Intl.DisplayNames('en',{type:'region'}).of('GB')]",0.0).unwrap();
        assert_eq!(labels.value, json!(["English", "United Kingdom"]));
    }

    #[test]
    fn locale_tags_and_router_responses_are_local_values() {
        let mut js = make_engine().unwrap();
        let out = js
            .eval(
                "(() => {
            const tag = new Intl.Locale('EN-us');
            const headers = new Headers({Location:'/pair'});
            const response = new Response(null, {status:307, headers});
            return [tag.language,tag.region,Intl.getCanonicalLocales(['en-us','en-US']),
                response.status,response.headers.get('location'),response.ok,typeof fetch];
        })()",
                0.0,
            )
            .unwrap();
        assert_eq!(
            out.value,
            json!(["en", "US", ["en-US"], 307, "/pair", false, "undefined"])
        );
        assert_eq!(
            js.eval("new Response('{\"ok\":true}').json()", 0.0)
                .unwrap()
                .value,
            json!({"ok":true})
        );
        assert!(js.eval("new Intl.Locale('not_valid')", 0.0).is_err());
    }

    #[test]
    fn unhandled_rejections_reach_the_console_after_microtasks_drain() {
        let mut js = make_engine().unwrap();
        let out = js
            .script(
                "
            Promise.reject(new Error('caught')).catch(() => {});
            Promise.reject(new Error('visible'));
        ",
                0.0,
            )
            .unwrap();
        assert_eq!(out.console.len(), 1);
        assert_eq!(out.console[0]["level"], "error");
        assert!(out.console[0]["text"].as_str().unwrap().contains("visible"));
        assert!(out.console[0]["text"]
            .as_str()
            .unwrap()
            .contains("eval_script:"));
        assert!(js.eval("42", 1.0).unwrap().console.is_empty());
    }

    #[test]
    fn abort_signals_cancel_listeners_and_obey_manual_time() {
        let mut js = make_engine().unwrap();
        js.script(
            "
            const controller = new AbortController();
            const reason = new Error('stopped');
            const timeout = AbortSignal.timeout(50);
            let fired = 0;
            controller.signal.onabort = () => fired++;
            window.addEventListener('test', () => fired += 100, {signal:controller.signal});
            controller.abort(reason);
            controller.abort();
            window.dispatchEvent(new Event('test'));
        ",
            0.0,
        )
        .unwrap();
        assert_eq!(js.eval("[controller.signal.aborted,controller.signal.reason===reason,fired,timeout.aborted]",0.0).unwrap().value, json!([true,true,1,false]));
        js.tick(50.0).unwrap();
        assert_eq!(
            js.eval("timeout.reason.name", 50.0).unwrap().value,
            "TimeoutError"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn rooted_graph_does_not_spend_script_cpu_on_blocked_time() {
        let mut js = make_engine().unwrap();
        js.bind_module_loader(Box::new(|_, _| Err("No imports".into())))
            .unwrap();
        js.bind_text(Box::new(|_| {
            std::thread::sleep(MODULE_INIT_BUDGET + Duration::from_millis(25));
            Some("ready".into())
        }))
        .unwrap();
        js.module(
            "kit://app/main.js",
            "__dormerText(0); for(let i=0; i<50000; i++) {}",
            0.0,
        )
        .unwrap();
    }

    #[test]
    fn initial_rooted_graph_has_a_separate_capped_initialization_budget() {
        let mut js = make_engine().unwrap();
        js.bind_module_loader(Box::new(|_, _| Err("No imports".into())))
            .unwrap();
        let init = js
            .module("kit://app/main.js", "for (;;) {}", 0.0)
            .unwrap_err();
        assert!(init.contains("500 ms"), "{init}");
        let later = js.eval("for (;;) {}", 0.0).unwrap_err();
        assert!(later.contains("100 ms"), "{later}");
    }

    #[test]
    fn event_listener_failures_are_reported_without_cancelling_other_listeners() {
        let mut js = make_engine().unwrap();
        let out = js
            .script(
                "
            window.addEventListener('custom', () => { throw new Error('broken listener') });
            window.addEventListener('custom', () => document.title='second listener');
            window.dispatchEvent(new Event('custom'));
        ",
                0.0,
            )
            .unwrap();
        assert_eq!(out.console[0]["level"], "error");
        assert!(out.console[0]["text"]
            .as_str()
            .unwrap()
            .contains("broken listener"));
        let title = js.eval("document.title", 0.0).unwrap().value;
        assert_eq!(title, "second listener");
    }

    #[test]
    fn mutation_observers_batch_only_matching_changes() {
        let mut js = make_engine().unwrap();
        js.seed_document(
            "about:blank",
            "",
            &json!([{"tag":"body","key":"body","domId":1}]),
            0.0,
        )
        .unwrap();
        js.script("
            globalThis.records = [];
            const observer = new MutationObserver(rows => records.push(rows.map(row =>
                [row.type, row.attributeName, row.addedNodes.length, row.oldValue])));
            observer.observe(document.body,{childList:true,subtree:true,attributeFilter:['hidden'],attributeOldValue:true});
            const child = document.createElement('p');
            document.body.appendChild(child);
            child.id = 'x';
            child.toggleAttribute('hidden');
            child.toggleAttribute('hidden');
        ",0.0).unwrap();
        let rows = js.eval("records", 0.0).unwrap().value;
        assert_eq!(
            rows,
            json!([[
                ["childList", null, 1, null],
                ["attributes", "hidden", 0, null],
                ["attributes", "hidden", 0, ""]
            ]])
        );
        js.script(
            "observer.disconnect(); child.toggleAttribute('hidden');",
            0.0,
        )
        .unwrap();
        assert_eq!(js.eval("records.length", 0.0).unwrap().value, 1);
    }

    #[test]
    fn history_is_local_survives_reseeding_and_emits_visible_urls() {
        let mut js = make_engine().unwrap();
        js.seed_document("kit://app/start/", "", &json!([]), 0.0)
            .unwrap();
        let changed = js
            .eval(
                "history.replaceState({page:1},''); history.pushState({page:2}, '', './next?q=1');",
                0.0,
            )
            .unwrap();
        assert_eq!(
            changed.ops.last().unwrap(),
            &json!({"op":"history","value":"kit://app/start/next?q=1"})
        );
        js.seed_document("kit://app/start/", "", &json!([]), 0.0)
            .unwrap();
        assert_eq!(
            js.eval("[location.pathname, history.state.page]", 0.0)
                .unwrap()
                .value,
            json!(["/start/next", 2])
        );
        for bad in [
            "https://example.invalid/",
            "kit://user@app/",
            "kit://app:17/",
            "//elsewhere/",
        ] {
            assert!(js
                .eval(&format!("history.pushState(null,'','{bad}')"), 0.0)
                .is_err());
        }
        js.eval("window.addEventListener('popstate', e=>document.title=String(e.state.page)); history.back()",0.0).unwrap();
        let back = js.tick(0.0).unwrap();
        assert_eq!(back.ops[0]["value"], "kit://app/start/");
        assert_eq!(js.eval("document.title", 0.0).unwrap().value, "1");
    }

    #[test]
    fn graphemes_keep_combining_marks_and_utf16_offsets() {
        let mut js = make_engine().unwrap();
        let result = js
            .eval(
                "Array.from(new Intl.Segmenter().segment('A\\u0301𠮷Z'), x=>[x.segment,x.index])",
                0.0,
            )
            .unwrap();
        assert_eq!(result.value, json!([["A\u{301}", 0], ["𠮷", 2], ["Z", 4]]));
    }

    #[test]
    fn mixed_content_keeps_text_around_child_elements_on_edit() {
        let mut js = make_engine().unwrap();
        js.seed_document(
            "about:blank",
            "",
            &json!([
                {"tag":"p","key":"#p","domId":1,"id":"p","children":["Buy ",2," tickets"]},
                {"tag":"b","key":"#count","domId":2,"parentId":1,"id":"count","children":["2"]}
            ]),
            0.0,
        )
        .unwrap();
        assert_eq!(
            js.eval("document.getElementById('p').textContent", 0.0)
                .unwrap()
                .value,
            "Buy 2 tickets"
        );
        let edited = js
            .eval("document.getElementById('p').firstChild.data = 'Get '", 0.0)
            .unwrap();
        assert_eq!(
            edited.ops[0],
            json!({"op":"set_children","key":"#p","value":["Get ",["b",{"id":"count"},["2"],2]," tickets"]})
        );
        let changed = js
            .eval("document.getElementById('count').textContent = '4'", 0.0)
            .unwrap();
        assert_eq!(changed.ops[0]["op"], "set_text");
        assert_eq!(
            js.eval("document.getElementById('p').textContent", 0.0)
                .unwrap()
                .value,
            "Get 4 tickets"
        );
    }

    #[test]
    fn intermediate_timer_deadlines_do_not_fire_animation_frames() {
        let mut js = make_engine().unwrap();
        let start = js.script("
            requestAnimationFrame(t => console.log('frame', t));
            setTimeout(() => { document.title='started'; setTimeout(() => console.log('done'),20) },30);
        ",0.0).unwrap();
        assert_eq!(start.next_timer_ms, Some(30.0));
        let middle = js.tick_timers(30.0).unwrap();
        assert_eq!(middle.timers_fired, 1);
        assert_eq!(middle.next_timer_ms, Some(50.0));
        assert!(middle.console.is_empty());
        let title = js.eval("document.title", 30.0).unwrap().value;
        assert_eq!(title, "started");
        let end = js.tick(100.0).unwrap();
        assert_eq!(end.timers_fired, 2);
        assert_eq!(end.console[0]["text"], "done");
        assert_eq!(end.console[1]["text"], "frame 100");
        assert_eq!(end.next_timer_ms, None);
    }

    #[test]
    fn timer_due_times_survive_json_exactly() {
        // A due time parsed one bit low never fires, and a live tab then stalls.
        let mut js = make_engine().unwrap();
        for i in 0..2000 {
            let now = 1.7982e12 + i as f64 * 1_234.567_89; // 17 digits, like a wall clock
            let due = js
                .eval("setTimeout(() => {}, 10); 0", now)
                .unwrap()
                .next_timer_ms;
            assert_eq!(due, Some(now + 10.0));
            assert_eq!(js.tick_timers(now + 10.0).unwrap().timers_fired, 1);
        }
    }

    #[test]
    fn custom_events_capture_bubble_cancel_and_unregister() {
        let mut js = make_engine().unwrap();
        js.seed_document(
            "about:blank",
            "",
            &json!([{"tag":"body","key":"body","domId":1},
            {"tag":"button","key":"#go","id":"go","parentId":1,"domId":2}]),
            0.0,
        )
        .unwrap();
        let out = js.eval("(() => {
            const events = [];
            document.body.addEventListener('test', () => events.push('capture'), true);
            window.addEventListener('test', e => { events.push(e.detail); e.preventDefault() }, {once:true});
            const button = document.getElementById('go');
            const event = new CustomEvent('test',{detail:42,bubbles:true,cancelable:true});
            const result = button.dispatchEvent(event);
            button.dispatchEvent(new Event('test'));
            return [events, result, event.defaultPrevented, event.target===button, event.currentTarget];
        })()", 0.0).unwrap();
        assert_eq!(
            out.value,
            json!([["capture", 42, "capture"], false, true, true, null])
        );
    }

    #[test]
    fn dynamic_import_loading_does_not_spend_the_entry_script_cpu_budget() {
        let mut js = make_engine().unwrap();
        js.bind_module_loader(Box::new(|_, _| {
            std::thread::sleep(Duration::from_millis(125));
            Ok((
                "kit://app/chunk.js".into(),
                "export const value = 42".into(),
            ))
        }))
        .unwrap();
        js.module(
            "kit://app/main.js",
            "
            const chunk=await import('./chunk.js');
            for (let n=0; n<50000; n++) globalThis.answer=chunk.value;
        ",
            0.0,
        )
        .unwrap();
        assert_eq!(js.eval("answer", 1.0).unwrap().value, 42);
    }

    #[test]
    fn rooted_links_and_url_objects_resolve_without_network_privileges() {
        let mut js = make_engine().unwrap();
        js.seed_document("kit://app/index.html", "", &json!([{"key":"l","tag":"link","attrs":{"href":"/assets/main.js","rel":"modulepreload"}}]), 0.0).unwrap();
        let result = js
            .eval(
                "(() => {
            const asset = new URL('../main.js', 'kit://app/assets/chunks/index.js');
            const other = new URL('https://EXAMPLE.invalid:443/path?a=one+two&a=3#top');
            const values = other.searchParams.getAll('a');
            other.searchParams.set('a','4 5');
            return [asset.href, document.getElementsByTagName('link')[0].href, values,
                    other.href, location.pathname, typeof fetch];
        })()",
                0.0,
            )
            .unwrap();
        assert_eq!(
            result.value,
            json!([
                "kit://app/assets/main.js",
                "kit://app/assets/main.js",
                ["one two", "3"],
                "https://example.invalid/path?a=4+5#top",
                "/index.html",
                "undefined"
            ])
        );
        assert!(js.eval("new URL('x'.repeat(10000))", 0.0).is_err());
    }

    #[test]
    fn formats_supported_numbers_and_rejects_unknown_locales() {
        let mut js = make_engine().unwrap();
        let result = js
            .eval(
                "(() => {
            const usd = new Intl.NumberFormat('en-US',{style:'currency', currency:'USD'});
            return [usd.format(1005.005), usd.format(-6), Intl.NumberFormat().format(123456.78),
                (18420).toLocaleString('en-US'), (18420).toLocaleString('en', {useGrouping:false}),
                (9007199254740993n).toLocaleString()];
        })()",
                0.0,
            )
            .unwrap();
        assert_eq!(
            result.value,
            json!([
                "$1,005.01",
                "-$6.00",
                "123,456.78",
                "18,420",
                "18420",
                "9,007,199,254,740,993"
            ])
        );
        assert!(js.eval("new Intl.NumberFormat('fr')", 0.0).is_err());
    }

    #[test]
    fn utc_dates_use_virtual_time_and_reject_unsupported_time_zones() {
        let mut js = make_engine().unwrap();
        let out = js.eval("[new Intl.DateTimeFormat('en-US',{month:'long'}).format(),
            Intl.DateTimeFormat().resolvedOptions().timeZone,
            new Intl.DateTimeFormat('en-CA',{year:'numeric',month:'2-digit',day:'2-digit'}).format(),
            new Intl.DateTimeFormat('en-US',{hour:'numeric',minute:'2-digit',hour12:false}).format()]",
            3600000.0).unwrap();
        assert_eq!(out.value, json!(["January", "UTC", "1970-01-01", "01:00"]));
        assert_eq!(js.eval("new Intl.DateTimeFormat(undefined,{dateStyle:'medium',timeStyle:'short'}).format(0)",0.0).unwrap().value,"Jan 1, 1970, 12:00 AM");
        assert!(js
            .eval(
                "new Intl.DateTimeFormat('en-US',{timeZone:'Europe/London'})",
                0.0
            )
            .is_err());
    }

    // Run under a non-UTC TZ, such as Europe/London, to catch host zone leaks.
    #[test]
    fn local_date_fields_parsing_and_strings_ignore_the_host_zone() {
        let mut js = make_engine().unwrap();
        let out = js
            .eval(
                "(() => {
            const d = new Date(2026, 6, 1, 23, 30);
            class Stamp extends Date {}
            const s = new Stamp(99, 0);
            const set = new Date(0);
            set.setHours(5);
            set.setFullYear(2000);
            const iso = v => new Date(v).toISOString();
            return [d.toISOString(), d.getHours(), d.getDay(), d.getTimezoneOffset(), String(d),
                d.toLocaleString(), iso('2026-07-01T23:30'), iso('Jul 1 2026 23:30'),
                iso('Jul 1 2026 23:30 GMT+0100'), iso('2026-07-01'), Date.parse(String(d)) === +d,
                s instanceof Date && s instanceof Stamp, s.getFullYear(), set.toISOString(),
                String(new Date(NaN)), new Date(NaN).getTimezoneOffset(), Date.UTC(1970, 0, 2),
                new Date(3600000).getHours(), Date()];
        })()",
                3600000.0,
            )
            .unwrap();
        assert_eq!(
            out.value,
            json!([
                "2026-07-01T23:30:00.000Z",
                23,
                3,
                0,
                "Wed Jul 01 2026 23:30:00 GMT+0000",
                "07/01/2026, 11:30:00 PM",
                "2026-07-01T23:30:00.000Z",
                "2026-07-01T23:30:00.000Z",
                "2026-07-01T22:30:00.000Z",
                "2026-07-01T00:00:00.000Z",
                true,
                true,
                1999,
                "2000-01-01T05:00:00.000Z",
                "Invalid Date",
                null,
                86400000,
                1,
                "Thu Jan 01 1970 01:00:00 GMT+0000"
            ])
        );
    }

    #[test]
    fn local_calendar_matches_utc_across_month_and_dst_boundaries() {
        let mut js = make_engine().unwrap();
        for year in [1969, 2000, 2024, 2026, 2100] {
            let source = format!("(() => {{
                for(let month=0;month<12;month++) for(const day of [0,1,8,25,31]) {{
                    const t=Date.UTC({year},month,day,1,30);
                    const d=new Date(t);
                    if (d.getTimezoneOffset()!==0 || d.getDate()!==d.getUTCDate() ||
                        d.getHours()!==d.getUTCHours() || Date.parse(d.toISOString().slice(0,-1))!==t) return false;
                }}
                return true;
            }})()");
            assert_eq!(js.eval(&source, 0.).unwrap().value, true, "year {year}");
        }
    }

    #[test]
    fn a_module_tag_already_imported_is_not_evaluated_again() {
        let mut js = make_engine().unwrap();
        let b = (
            "kit://app/b.js",
            "globalThis.runs = (globalThis.runs || 0) + 1;",
        );
        js.bind_module_loader(Box::new(move |_, _| Ok((b.0.into(), b.1.into()))))
            .unwrap();
        js.module("kit://app/a.js", "import './b.js';", 0.0)
            .unwrap();
        js.module(b.0, b.1, 0.0).unwrap();
        assert_eq!(js.eval("runs", 0.0).unwrap().value, 1);
    }

    #[test]
    fn os_random_draws_are_tracked_and_only_integer_views_are_filled() {
        let mut js = make_engine().unwrap();
        js.eval("Math.random()", 0.0).unwrap();
        assert!(js
            .eval("crypto.getRandomValues(new Float32Array(4))", 0.0)
            .is_err());
        assert!(js
            .eval("crypto.getRandomValues(new Uint8Array(65537))", 0.0)
            .is_err());
        assert!(!js.uses_os_random());
        let result = js.eval("(() => {
            const bytes = new Uint8Array(34);
            const view = new Uint16Array(bytes.buffer, 2, 15);
            return [crypto.getRandomValues(view) === view, bytes[0], bytes[33], view.some(x => x !== 0)];
        })()",0.0).unwrap();
        assert_eq!(result.value, json!([true, 0, 0, true]));
        assert!(js.uses_os_random());
    }

    #[test]
    fn only_rooted_modules_receive_the_larger_heap() {
        let mut js = make_engine().unwrap();
        let allocation = "new ArrayBuffer(36 * 1024 * 1024).byteLength";
        assert!(js.eval(allocation, 0.0).is_err());
        js.bind_module_loader(Box::new(|_, _| Err("No imports".into())))
            .unwrap();
        assert!(js.eval(allocation, 0.0).is_err());
        js.module("kit://app/index.js", "export const value = 1", 0.0)
            .unwrap();
        assert_eq!(js.eval(allocation, 0.0).unwrap().value, 36 * 1024 * 1024);
        let error = js
            .eval("new ArrayBuffer(72 * 1024 * 1024)", 0.0)
            .unwrap_err();
        assert!(error.contains("64 MiB"), "{error}");
    }

    #[test]
    fn guest_recursion_has_a_stack_limit_and_primitive_throws_are_diagnostic() {
        let mut js = make_engine().unwrap();
        let error = js.script("throw 'bad boot'", 0.0).unwrap_err();
        assert!(error.contains("bad boot"), "{error}");
        assert!(js
            .eval("(function recurse(){ return recurse() })()", 0.0)
            .is_err());
        assert_eq!(js.eval("40 + 2", 0.0).unwrap().value, 42);
    }

    #[test]
    fn module_and_inline_scripts_cannot_consume_the_graph_load_budget() {
        let mut js = make_engine().unwrap();
        let start = std::time::Instant::now();
        assert!(js.module("kit://app/bad.js", "for (;;) {}", 0.0).is_err());
        assert!(js.script("for (;;) {}", 0.0).is_err());
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(js.eval("40+2", 0.0).unwrap().value, 42);
    }

    #[test]
    fn module_preload_follows_host_support() {
        let mut js = make_engine().unwrap();
        for supported in [false, true] {
            js.seed_document(
                "kit://app/",
                "",
                &json!([{"key":"html[0]","tag":"html","modulePreload":supported}]),
                0.0,
            )
            .unwrap();
            assert_eq!(
                js.eval(
                    "document.createElement('link').relList.supports('modulepreload')",
                    0.0
                )
                .unwrap()
                .value,
                supported
            );
        }
    }

    #[test]
    fn utf8_converts_typed_array_views_without_losing_multibyte_boundaries() {
        let mut js = make_engine().unwrap();
        let out = js.eval("(() => {
            const data = new TextEncoder().encode('xAé界');
            const view = data.subarray(1);
            const partial = new Uint8Array(2);
            const used = new TextEncoder().encodeInto('Aé', partial);
            return [data.length, new TextDecoder().decode(view), used.read, used.written, partial[0]];
        })()", 0.0).unwrap();
        assert_eq!(out.value, json!([7, "Aé界", 1, 1, 65]));
        assert!(js
            .eval(
                "new TextDecoder('utf-8',{fatal:true}).decode(new Uint8Array([255]))",
                0.0
            )
            .is_err());
    }

    #[test]
    fn reports_the_module_location_without_source_text() {
        let mut js = make_engine().unwrap();
        let error = js
            .module(
                "kit://app/js/main.js",
                "const privateLabel = 'not public';\nthrow new Error('invalid');",
                0.0,
            )
            .unwrap_err();
        assert!(error.contains("main.js:2:"), "{error}");
        assert!(!error.contains("privateLabel"));
    }

    #[test]
    fn html_theme_and_media_follow_attributes_and_viewport() {
        let mut js = make_engine().unwrap();
        let nodes = json!([{"key":"html[0]","domId":1,"tag":"html","attrs":{"class":"base"},"viewport":{"width":700, "height":450, "dpr":2}}]);
        js.seed_document("kit://app/", "App", &nodes, 0.0).unwrap();
        let out = js
            .eval(
                "(() => {
            const html = document.documentElement;
            html.dataset.themeId = 'studio';
            const id = html.dataset.themeId;
            delete html.dataset.themeId;
            html.classList.toggle('dark', false);
            html.classList.add('ready');
            return [id, html.className, html.classList.contains('ready'), window.innerWidth,
              matchMedia('(min-width: 600px)').matches, matchMedia('(max-width: 500px)').matches];
        })()",
                0.0,
            )
            .unwrap();
        assert_eq!(
            out.value,
            json!(["studio", "base ready", true, 700, true, false])
        );
        assert_eq!(out.ops[0]["name"], "data-theme-id");
        assert_eq!(out.ops[1]["op"], "remove_attr");
        assert!(js
            .eval(
                "document.createElement('canvas').getContext('2d') === null",
                0.0
            )
            .unwrap()
            .value
            .as_bool()
            .unwrap());
        assert_eq!(js.eval("(() => {
            const el = document.documentElement;
            el.style.setProperty('--size','1px');
            return [el.toggleAttribute('data-open'), el.toggleAttribute('data-open'), el.style.removeProperty('--size')];
        })()",0.0).unwrap().value,json!([true,false,"1px"]));
    }

    #[test]
    fn modules_resolve_only_from_host_and_share_the_module_cache() {
        let mut js = make_engine().unwrap();
        js.bind_module_loader(Box::new(|base, request| {
            if base == "kit://app/ui/main.js" && request == "./value.js" {
                Ok(("kit://app/ui/value.js".into(), "globalThis.loads=(globalThis.loads||0)+1; export const value = 42; export const url=import.meta.url".into()))
            } else {
                Err("Missing rooted module".into())
            }
        })).unwrap();
        js.module(
            "kit://app/ui/main.js",
            "
            import {value, url} from './value.js';
            const again = await import('./value.js');
            document.title = String(value + again.value);
            globalThis.observed = [loads, url, import.meta.url, Date.now()];
        ",
            17.0,
        )
        .unwrap();
        assert_eq!(js.eval("document.title", 17.0).unwrap().value, "84");
        assert_eq!(
            js.eval("observed", 17.0).unwrap().value,
            json!([1, "kit://app/ui/value.js", "kit://app/ui/main.js", 17])
        );
        assert!(js
            .module(
                "kit://app/no.js",
                "import 'https://example.invalid/module.js'",
                0.0
            )
            .is_err());
    }

    #[test]
    fn created_elements_commit_once_then_dispatch_to_the_same_listener() {
        let mut js = make_engine().unwrap();
        let root = json!({"key":"#root","id":"root","domId":1,"attrs":{"id":"root"},"tag":"div","text":""});
        js.seed_document("kit://app/", "", &json!([root]), 0.0)
            .unwrap();
        let out = js
            .script(
                "
            const root = document.getElementById('root');
            const button = document.createElement('button');
            button.id = 'inc';
            button.textContent = '0 < 1';
            button.setAttribute('title', '\"hi\"');
            root.appendChild(button);
            root.addEventListener('click', event => event.target.textContent = '1', false);
        ",
                0.0,
            )
            .unwrap();
        assert_eq!(out.ops.len(), 1);
        assert_eq!(
            out.ops[0],
            json!({"op":"set_children","key":"#root","value":[["button",{"id":"inc","title":"\"hi\""},["0 < 1"],null]]})
        );
        js.seed_document("kit://app/", "", &json!([root,{"key":"#inc","tag":"button","id":"inc","domId":2,"parentId":1,"attrs":{"id":"inc"},"text":"0 < 1"}]), 0.0).unwrap();
        let clicked = js
            .dispatch_event("#inc", "click", &json!({"isTrusted":false}), 1.0)
            .unwrap();
        assert_eq!(
            clicked.ops,
            vec![json!({"op":"set_text","key":"#inc","value":"1"})]
        );
        assert_eq!(
            js.eval(
                "button === document.getElementById('inc') && button.parentNode === root",
                1.0
            )
            .unwrap()
            .value,
            true
        );
    }

    #[test]
    fn oversized_results_are_rejected_without_closing_the_vm() {
        let mut js = make_engine().unwrap();
        assert!(js.eval("'x'.repeat(4 * 1024 * 1024)", 0.0).is_err());
        assert_eq!(js.eval("6 * 7", 1.0).unwrap().value, 42);
    }

    #[test]
    fn interrupts_runaway_code_and_bounds_the_heap() {
        let mut js = make_engine().unwrap();
        assert!(js.eval("for (;;) {}", 0.0).is_err());
        assert!(js.eval("new ArrayBuffer(64 * 1024 * 1024)", 0.0).is_err());
        assert_eq!(js.eval("Promise.resolve(42)", 0.0).unwrap().value, 42);
        js.eval("setTimeout(() => { while (true) {} }, 0)", 0.0)
            .unwrap();
        assert!(js.tick(1.0).is_err());
    }

    #[test]
    fn exceptions_do_not_repeat_side_effects_or_leak_dom_ops() {
        let mut js = make_engine().unwrap();
        js.eval("globalThis.calls = 0", 0.0).unwrap();
        assert!(js
            .eval(
                "(() => { calls++; document.title = 'bad'; throw Error('bad') })()",
                1.0
            )
            .is_err());
        let after = js.eval("calls", 2.0).unwrap();
        assert_eq!(after.value, 1);
        assert!(after.ops.is_empty());
    }

    #[test]
    fn date_random_and_intervals_replay_identically() {
        let sequence = || {
            let mut js = make_engine().unwrap();
            js.eval(
                "globalThis.times = []; setInterval(() => times.push(+new Date()), 10)",
                0.0,
            )
            .unwrap();
            assert_eq!(js.tick(35.0).unwrap().timers_fired, 3);
            js.eval("[times, Date.now(), +new Date(), Math.random()]", 35.0)
                .unwrap()
                .value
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
        js.seed_document("http://local/", "Test", &nodes, 100.0)
            .unwrap();
        let now = js.eval("Date.now()", 100.0).unwrap();
        assert_eq!(now.value, json!(100));
        js.eval("setTimeout(() => { console.log('ticked'); document.getElementById('cta').style.color = '#fff'; }, 50)", 100.0).unwrap();
        let early = js.tick(120.0).unwrap();
        assert_eq!(early.timers_fired, 0);
        let fired = js.tick(150.0).unwrap();
        assert_eq!(fired.timers_fired, 1);
        assert_eq!(fired.ops[0]["op"], "set_style");
        assert_eq!(fired.console[0]["text"], "ticked");
        let clicked = js
            .dispatch_event("#cta", "click", &json!({ "isTrusted": true }), 150.0)
            .unwrap();
        assert_eq!(clicked.ops[0]["value"], "Done");
    }
}
