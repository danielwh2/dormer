//! macOS worker only. The parent owns the deadline and can terminate a stuck VM.
use super::*;
use core_foundation::{
    base::TCFType,
    string::{CFString, CFStringRef},
};
use std::ffi::c_void;

extern "C" {
    fn dormer_jsc_new() -> *mut c_void;
    fn dormer_jsc_free(handle: *mut c_void);
    fn dormer_jsc_eval(
        handle: *mut c_void,
        host: *const c_void,
        source: CFStringRef,
        failed: *mut bool,
    ) -> CFStringRef;
}

#[derive(Default)]
struct Bindings {
    select: Option<SelectNodes>,
    parse: Option<ParseHtml>,
    text: Option<ReadText>,
    random: Cell<bool>,
}

impl Bindings {
    fn call(&self, input: &str) -> Option<Value> {
        let a: Value = serde_json::from_str(input).ok()?;
        let text = || a[1].as_str().map(str::to_owned);
        let second = || a[2].as_str().map(str::to_owned);
        Some(match a[0].as_str()? {
            "URL" => json!(parse_url(text()?, second())),
            "Params" => json!(parse_params(text()?)),
            "Graphemes" => json!(grapheme_widths(text()?)),
            "Locale" => json!(parse_locale(text()?)),
            "Location" => json!(source_location(a[1].as_str()?).unwrap_or_default()),
            "DisplayName" => json!(display_name(text()?, second()?, a[3].as_str()?.into())),
            "Select" => json!(self.select.as_ref()?(text()?, second())),
            "Parse" => json!(self.parse.as_ref()?(text()?, second()?)),
            "Text" => json!(self.text.as_ref()?(a[1].as_u64()? as usize)),
            "Encode" => json!(a[1].as_str()?.as_bytes()),
            "Decode" => {
                let bytes: Vec<u8> = serde_json::from_value(a[1].clone()).ok()?;
                if a[2] == true {
                    json!(String::from_utf8(bytes).ok())
                } else {
                    json!(String::from_utf8_lossy(&bytes))
                }
            }
            "Random" => {
                let n = a[1].as_u64()?;
                if n > 65536 {
                    return None;
                }
                let mut bytes = vec![0; n as usize];
                getrandom::fill(&mut bytes).ok()?;
                if n != 0 {
                    self.random.set(true);
                }
                json!(bytes)
            }
            _ => return None,
        })
    }
}

// The bridge installs this borrow only during evaluateScript, on the calling thread.
#[no_mangle]
unsafe extern "C" fn dormer_jsc_call(host: *const Bindings, request: CFStringRef) -> CFStringRef {
    let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let request = unsafe { CFString::wrap_under_get_rule(request) };
        let host = unsafe { &*host };
        host.call(&request.to_string())
            .unwrap_or_default()
            .to_string()
    }))
    .unwrap_or_else(|_| "null".into());
    let owned = std::mem::ManuallyDrop::new(CFString::new(&reply));
    owned.as_concrete_TypeRef()
}

struct JavaScriptCore {
    context: *mut c_void,
    host: Bindings,
}

impl Drop for JavaScriptCore {
    fn drop(&mut self) {
        unsafe { dormer_jsc_free(self.context) }
    }
}

pub fn javascriptcore() -> Result<Box<dyn JsEngine>, String> {
    let context = unsafe { dormer_jsc_new() };
    if context.is_null() {
        return Err("Cannot create JavaScriptCore context".into());
    }
    let engine = JavaScriptCore {
        context,
        host: Bindings::default(),
    };
    engine.run(include_str!("jsc.js"))?;
    engine.run(DOM_BOOTSTRAP)?;
    Ok(Box::new(engine))
}

impl JavaScriptCore {
    fn run(&self, source: &str) -> Result<String, String> {
        let source = CFString::new(source);
        let mut failed = false;
        // The context is retained until Drop. The returned string transfers ownership.
        let result = unsafe {
            let raw = dormer_jsc_eval(
                self.context,
                std::ptr::from_ref(&self.host).cast(),
                source.as_concrete_TypeRef(),
                &mut failed,
            );
            CFString::wrap_under_create_rule(raw)
        }
        .to_string();
        if failed {
            Err(format!("JavaScriptCore: {result}"))
        } else {
            Ok(result)
        }
    }

    fn turn(&self, source: &str, clock: f64, drain: &str) -> Result<JsEvalOutput, String> {
        self.run(&format!(
            "__dormerBegin(); globalThis.__dormerClockMs={clock}"
        ))?;
        self.run(source)?;
        parse_output(&self.run(drain)?)
    }
}

impl JsEngine for JavaScriptCore {
    fn supports_modules(&self) -> bool {
        false
    }
    fn uses_os_random(&self) -> bool {
        self.host.random.get()
    }
    fn bind_module_loader(&mut self, _: LoadModule) -> Result<(), String> {
        Ok(())
    }
    fn module(&mut self, _: &str, _: &str, _: f64) -> Result<JsEvalOutput, String> {
        Err("JavaScriptCore workers support classic scripts only. Use QuickJS for modules".into())
    }
    fn bind_selector(&mut self, select: SelectNodes) -> Result<(), String> {
        self.host.select = Some(select);
        Ok(())
    }
    fn bind_parser(&mut self, parse: ParseHtml) -> Result<(), String> {
        self.host.parse = Some(parse);
        Ok(())
    }
    fn bind_text(&mut self, read: ReadText) -> Result<(), String> {
        self.host.text = Some(read);
        Ok(())
    }
    fn seed_document(
        &mut self,
        url: &str,
        title: &str,
        nodes: &Value,
        clock: f64,
    ) -> Result<(), String> {
        let data = json!([url, title, nodes, clock]).to_string();
        self.run(&format!("__dormerSeed(...JSON.parse({}))", json!(data)))?;
        Ok(())
    }
    fn script(&mut self, source: &str, clock: f64) -> Result<JsEvalOutput, String> {
        self.turn(
            &format!("{source}\n;void 0"),
            clock,
            "__dormerDrain(null,0)",
        )
    }
    fn eval(&mut self, code: &str, clock: f64) -> Result<JsEvalOutput, String> {
        self.turn(
            &format!("__dormerCapture(__dormerEval({}))", json!(code)),
            clock,
            "__dormerFinish()",
        )
    }
    fn tick(&mut self, clock: f64) -> Result<JsEvalOutput, String> {
        self.turn(
            &format!("__dormerCapture(__dormerTick({clock}))"),
            clock,
            "__dormerFinish(true)",
        )
    }
    fn tick_timers(&mut self, clock: f64) -> Result<JsEvalOutput, String> {
        self.turn(
            &format!("__dormerCapture(__dormerTick({clock},false))"),
            clock,
            "__dormerFinish(true)",
        )
    }
    fn dispatch_event(
        &mut self,
        key: &str,
        event: &str,
        detail: &Value,
        clock: f64,
    ) -> Result<JsEvalOutput, String> {
        self.turn(
            &format!("__dormerDispatch(...{})", json!([key, event, detail])),
            clock,
            "__dormerDrain(true,0)",
        )
    }
}
