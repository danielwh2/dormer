(() => {
  globalThis.__dormerOps = [];
  globalThis.__dormerConsole = [];
  globalThis.__dormerClockMs = 0;
  globalThis.__dormerSeq = 1;
  globalThis.__dormerTimers = [];
  const frames = new Map();
  globalThis.__dormerNodes = [];
  globalThis.__dormerTitle = '';

  const NativeDate = Date;
  const proto = NativeDate.prototype;
  const getTime = proto.getTime;
  // Scene time has no zone. QuickJS reads local fields from the host zone, so local is UTC here.
  for (const name of ['FullYear','Month','Date','Day','Hours','Minutes','Seconds','Milliseconds']) {
    proto['get' + name] = proto['getUTC' + name];
    if (name !== 'Day') proto['set' + name] = proto['setUTC' + name];
  }
  proto.getYear = function () { return this.getUTCFullYear() - 1900; };
  proto.setYear = function (value) {
    getTime.call(this);
    let year = +value;
    if (Number.isFinite(year)) {
      year = Math.trunc(year);
      if (year >= 0 && year < 100) year += 1900;
    }
    return Number.isNaN(year) ? this.setTime(NaN) : this.setUTCFullYear(year);
  };
  proto.getTimezoneOffset = function () { return Number.isNaN(getTime.call(this)) ? NaN : 0; };
  // The QuickJS layouts, read in UTC.
  const pad = n => String(n).padStart(2, '0');
  const formats = {
    toDateString: (y, mo, d, wd) => `${'SunMonTueWedThuFriSat'.substr(wd * 3, 3)} ${'JanFebMarAprMayJunJulAugSepOctNovDec'.substr(mo * 3, 3)} ${pad(d)} ${y}`,
    toTimeString: (y, mo, d, wd, h, m, s) => `${pad(h)}:${pad(m)}:${pad(s)} GMT+0000`,
    toLocaleDateString: (y, mo, d) => `${pad(mo + 1)}/${pad(d)}/${y}`,
    toLocaleTimeString: (y, mo, d, wd, h, m, s) => `${pad((h + 11) % 12 + 1)}:${pad(m)}:${pad(s)} ${h < 12 ? 'A' : 'P'}M`,
  };
  formats.toString = (...f) => formats.toDateString(...f) + ' ' + formats.toTimeString(...f);
  formats.toLocaleString = (...f) => formats.toLocaleDateString(...f) + ', ' + formats.toLocaleTimeString(...f);
  for (const [name, format] of Object.entries(formats)) {
    proto[name] = function () {
      if (Number.isNaN(getTime.call(this))) return 'Invalid Date';
      const y = this.getUTCFullYear();
      return format((y < 0 ? '-' : '') + String(Math.abs(y)).padStart(4, '0'), this.getUTCMonth(),
        this.getUTCDate(), this.getUTCDay(), this.getUTCHours(), this.getUTCMinutes(), this.getUTCSeconds());
    };
  }
  // QuickJS reads zone-less date-times, and non-ISO strings without a zone, in the host zone.
  // ponytail: zone tokens are matched by pattern, so a parenthesized "(PST)" still counts as a zone.
  const isoDateTime = /^([+-]\d{6}|\d{4})(-\d\d){0,2}T\d\d:\d\d(:\d\d([.,]\d+)?)?/;
  const isoDate = /^([+-]\d{6}|\d{4})(-\d\d){0,2}$/;
  const zoned = /(^|[^a-z])(gmt|ut|z|[ecmp][sd]t|[wce]es?t)|\d:\d.*[+-]\d/i;
  const parse = value => {
    const text = String(value);
    const iso = isoDateTime.exec(text);
    if (iso) return NativeDate.parse(iso[0] === text ? text + 'Z' : text);
    return NativeDate.parse(isoDate.test(text) || zoned.test(text) ? text : text + ' Z');
  };
  function SceneDate(...args) {
    if (!new.target) return new NativeDate(SceneDate.now()).toString();
    if (!args.length) args = [SceneDate.now()];
    else if (args.length > 1) args = [NativeDate.UTC(...args)];
    else if (typeof args[0] === 'string') args = [parse(args[0])];
    return Reflect.construct(NativeDate, args, new.target);
  }
  SceneDate.prototype = NativeDate.prototype;
  SceneDate.prototype.constructor = SceneDate;
  SceneDate.now = () => Math.floor(globalThis.__dormerClockMs);
  SceneDate.parse = parse;
  SceneDate.UTC = NativeDate.UTC;
  globalThis.Date = SceneDate;
  globalThis.performance = { now: () => globalThis.__dormerClockMs };
  // The deterministic locale is en-US. Reject formats outside this subset.
  class Locale {
    constructor(value) {
      const data = __dormerLocale(String(value));
      if (!data) throw new RangeError('Invalid locale');
      Object.assign(this, JSON.parse(data));
      if (!this.region) delete this.region;
      if (!this.script) delete this.script;
    }
    toString() { return this.tag; }
  }
  const getCanonicalLocales = value => [...new Set([].concat(value ?? []).map(name => String(new Locale(name))))];
  function NumberFormat(locale = 'en-US', options = {}) {
    if (!new.target) return new NumberFormat(locale, options);
    locale = getCanonicalLocales(locale)[0] ?? 'en-US';
    const { style = 'decimal', currency, useGrouping = true } = options;
    if (!['en','en-us'].includes(String(locale).toLowerCase()) ||
        !['decimal','currency'].includes(style) ||
        Object.keys(options).some(k => !['style','currency','useGrouping','minimumFractionDigits','maximumFractionDigits'].includes(k))) {
      throw new RangeError('Unsupported number format');
    }
    const symbols = {USD:'$', EUR:'€', GBP:'£', JPY:'¥', CAD:'CA$'};
    const code = String(currency).toUpperCase();
    if (style === 'currency' && !Object.hasOwn(symbols, code)) throw new RangeError('Unsupported currency');
    const prefix = style === 'currency' ? symbols[code] : '';
    const digits = prefix && code !== 'JPY' ? 2 : 0;
    const min = options.minimumFractionDigits ?? Math.min(digits, options.maximumFractionDigits ?? digits);
    const max = options.maximumFractionDigits ?? Math.max(min, prefix ? digits : 3);
    if (!Number.isInteger(min) || !Number.isInteger(max) || min < 0 || min > max || max > 20) {
      throw new RangeError('Invalid fraction digits');
    }
    this.resolvedOptions = () => ({locale:'en-US', style, currency, useGrouping, minimumFractionDigits:min, maximumFractionDigits:max});
    this.format = value => {
      const n = typeof value === 'bigint' ? value : Number(value);
      const sign = n < 0 || Object.is(n,-0) ? '-' : '';
      if (typeof n === 'number' && !Number.isFinite(n)) return sign + prefix + (Number.isNaN(n) ? 'NaN' : '∞');
      // Round the decimal representation, avoiding binary rounding at half cents.
      const [mantissa, exp = 0] = String(n < 0 ? -n : n).split('e');
      const [whole, fraction = ''] = mantissa.split('.');
      const shift = max + Number(exp) - fraction.length;
      const scale = 10n ** BigInt(Math.abs(shift));
      const units = BigInt(whole + fraction);
      const rounded = shift >= 0 ? units * scale : (units + scale / 2n) / scale;
      const raw = String(rounded).padStart(max + 1, '0');
      const integer = raw.slice(0, raw.length - max);
      const decimals = raw.slice(raw.length - max).replace(/0+$/, '').padEnd(min, '0');
      const grouped = useGrouping ? integer.replace(/\B(?=(\d{3})+(?!\d))/g, ',') : integer;
      return sign + prefix + grouped + (decimals ? '.' + decimals : '');
    };
  }
  const months = 'January February March April May June July August September October November December'.split(' ');
  // Both engines use Scene's locale rules, including prototype calls in page scripts.
  for (const type of [Number, BigInt]) {
    const valueOf = type.prototype.valueOf;
    type.prototype.toLocaleString = function (locale, options) {
      return new NumberFormat(locale, options).format(valueOf.call(this));
    };
  }
  NumberFormat.supportedLocalesOf = locales => getCanonicalLocales(locales).filter(locale => ['en','en-US'].includes(locale));
  const dateLocales = ['en', 'en-US', 'en-CA'];
  function DateTimeFormat(locale = 'en-US', options = {}) {
    if (!new.target) return new DateTimeFormat(locale, options);
    locale = getCanonicalLocales(locale)[0] ?? 'en-US';
    if (!dateLocales.includes(locale) || (options.timeZone && options.timeZone !== 'UTC')) {
      throw new RangeError('Scene supports English UTC dates only');
    }
    const valid = ['year','month','day','hour','minute','second','hour12','timeZone','hourCycle','dateStyle','timeStyle'];
    if (Object.keys(options).some(k => !valid.includes(k))) throw new RangeError('Unsupported date option');
    let {year, month, day, hour, minute, second, hourCycle} = options;
    const {dateStyle, timeStyle} = options;
    if (dateStyle || timeStyle) {
      if ([year,month,day,hour,minute,second].some(Boolean)) throw new TypeError('Cannot combine date styles and fields');
      if (dateStyle) {
        if (!['short','medium','long','full'].includes(dateStyle)) throw new RangeError('Unsupported date style');
        year = dateStyle === 'short' ? '2-digit' : 'numeric';
        month = dateStyle === 'short' ? 'numeric' : dateStyle === 'medium' ? 'short' : 'long';
        day = 'numeric';
      }
      if (timeStyle) {
        if (!['short','medium'].includes(timeStyle)) throw new RangeError('Unsupported time style');
        hour = 'numeric';
        minute = '2-digit';
        if (timeStyle === 'medium') second = '2-digit';
      }
    }
    const hour12 = options.hour12 ?? (hourCycle === undefined || hourCycle === 'h12');
    if (![year,month,day,hour,minute,second].some(Boolean)) year = month = day = 'numeric';
    const pad = n => String(n).padStart(2,'0');
    this.resolvedOptions = () => ({locale,timeZone:'UTC',year,month,day,hour,minute,second,hour12});
    this.format = (input = Date.now()) => {
      const date = new Date(Number(input));
      if (!Number.isFinite(+date)) throw new RangeError('Invalid date');
      const y = date.getUTCFullYear();
      const m = date.getUTCMonth();
      const d = date.getUTCDate();
      const h = date.getUTCHours();
      const yyyy = year === '2-digit' ? pad(y % 100) : String(y);
      const dd = day === '2-digit' ? pad(d) : String(d);
      const mm = month === '2-digit' ? pad(m + 1) : String(m + 1);
      let calendar;
      if (month === 'long' || month === 'short') {
        calendar = month === 'long' ? months[m] : months[m].slice(0,3);
        if (day) calendar += ' ' + dd;
        if (year) calendar += (day ? ', ' : ' ') + yyyy;
      } else if (locale === 'en-CA') {
        calendar = [year && yyyy,month && mm,day && dd].filter(Boolean).join('-');
      } else {
        calendar = [month && mm,day && dd,year && yyyy].filter(Boolean).join('/');
      }
      const hh = hour12 ? h % 12 || 12 : h;
      const time = [hour && (hour === '2-digit' || !hour12 ? pad(hh) : String(hh)),
        minute && pad(date.getUTCMinutes()), second && pad(date.getUTCSeconds())].filter(Boolean).join(':');
      if (dateStyle === 'full') {
        const days = 'Sunday Monday Tuesday Wednesday Thursday Friday Saturday'.split(' ');
        calendar = days[date.getUTCDay()] + ', ' + calendar;
      }
      return [calendar,time && time + (hour && hour12 ? h < 12 ? ' AM' : ' PM' : '')].filter(Boolean).join(month === 'long' ? ' at ' : ', ');
    };
  }
  DateTimeFormat.supportedLocalesOf = locales => getCanonicalLocales(locales).filter(locale => dateLocales.includes(locale));
  class Segmenter {
    constructor(locale = 'en-US', {granularity = 'grapheme'} = {}) {
      if (granularity !== 'grapheme') throw new RangeError('Only grapheme segmentation is supported');
      this.locale = locale;
    }
    resolvedOptions() { return {locale:this.locale, granularity:'grapheme'}; }
    segment(value) {
      const input = String(value);
      const widths = __dormerGraphemes(input.toWellFormed());
      if (!widths) throw new RangeError('Segmentation exceeds 256 KiB');
      return {
        *[Symbol.iterator]() {
          let index = 0;
          for (const width of widths) {
            yield { input, index, segment:input.slice(index, index + width) };
            index += width;
          }
        },
        containing(offset) {
          for (const item of this) {
            if (offset >= item.index && offset < item.index + item.segment.length) return item;
          }
        }
      };
    }
  }
  globalThis.Intl = {getCanonicalLocales, Locale, NumberFormat, DateTimeFormat, Segmenter};
  if (typeof __dormerDisplayName === 'function') {
    Intl.DisplayNames = class DisplayNames {
      constructor(locales, {type, fallback = 'code'} = {}) {
        if (!['language','region','script','currency'].includes(type)) throw RangeError('Invalid display name type');
        this.locale = getCanonicalLocales(locales)[0] || 'en-US';
        this.type = type;
        this.fallback = fallback;
      }
      of(code) {
        return __dormerDisplayName(this.locale, this.type, String(code)) ?? (this.fallback === 'code' ? String(code) : undefined);
      }
    };
  }
  globalThis.crypto = {
    getRandomValues(view) {
      if (!ArrayBuffer.isView(view) || view instanceof DataView || view instanceof Float32Array ||
          view instanceof Float64Array || (typeof Float16Array !== 'undefined' && view instanceof Float16Array)) {
        throw new TypeError('Expected an integer typed array');
      }
      if (view.byteLength > 65536) throw new RangeError('Random request exceeds 65536 bytes');
      const bytes = __dormerRandom(view.byteLength);
      if (!bytes) throw Error('System random source unavailable');
      new Uint8Array(view.buffer, view.byteOffset, view.byteLength).set(bytes);
      return view;
    }
  };
  globalThis.TextEncoder = class TextEncoder {
    get encoding() { return 'utf-8'; }
    encode(text = '') { return __dormerEncode(String(text).toWellFormed()); }
    encodeInto(text, dest) {
      if (!(dest instanceof Uint8Array)) throw new TypeError('Expected Uint8Array');
      const bytes = this.encode(text);
      let written = Math.min(bytes.length, dest.length);
      while (written && (bytes[written] & 192) === 128) written--;
      const prefix = bytes.subarray(0, written);
      dest.set(prefix);
      return { read: __dormerDecode(prefix, true).length, written };
    }
  };
  globalThis.TextDecoder = class TextDecoder {
    constructor(label = 'utf-8', options = {}) {
      if (!['utf8', 'utf-8', 'unicode-1-1-utf-8'].includes(String(label).trim().toLowerCase())) {
        throw new RangeError('Scene supports UTF-8 only');
      }
      this.encoding = 'utf-8';
      this.fatal = !!options.fatal;
      this.ignoreBOM = !!options.ignoreBOM;
    }
    decode(input = new Uint8Array(), options = {}) {
      if (options.stream) throw Error('Streaming text decoding is unsupported');
      const bytes = ArrayBuffer.isView(input)
        ? new Uint8Array(input.buffer, input.byteOffset, input.byteLength)
        : new Uint8Array(input);
      const text = __dormerDecode(bytes, this.fatal);
      if (text === undefined) throw new TypeError('Invalid UTF-8 input');
      return this.ignoreBOM ? text : text.replace(/^\uFEFF/, '');
    }
  };
  let seed = 0x43e2d1a7;
  Math.random = () => {
    seed ^= seed << 13;
    seed ^= seed >>> 17;
    seed ^= seed << 5;
    return (seed >>> 0) / 4294967296;
  };

  // Only compilation may fall back to a statement body. Run the code exactly once.
  globalThis.__dormerEval = source => {
    let fn;
    try { fn = new Function('return (\n' + source + '\n)'); }
    catch (e) {
      if (!(e instanceof SyntaxError)) throw e;
      fn = new Function(source);
    }
    return fn();
  };

  const rejections = new Map();
  Object.defineProperty(globalThis, '__dormerTrackRejection', {
    value(promise, reason, handled) {
      if (handled) rejections.delete(promise);
      else if (rejections.size < 32) rejections.set(promise, reason);
    },
  });
  const emitConsole = (level, args) => {
    const text = args.map(a => {
      if (a instanceof Error) return String(a).slice(0,256) + __dormerLocation(String(a.stack ?? ''));
      try { return typeof a === 'object' ? JSON.stringify(a) : String(a); }
      catch { return Object.prototype.toString.call(a); }
    }).join(' ').slice(0, 4096);
    if (globalThis.__dormerConsole.length < 200) globalThis.__dormerConsole.push({ level, text });
  };
  globalThis.console = {
    log: (...a) => emitConsole('log', a),
    info: (...a) => emitConsole('info', a),
    warn: (...a) => emitConsole('warn', a),
    error: (...a) => emitConsole('error', a),
    debug: (...a) => emitConsole('debug', a),
  };

  // A timer set from five timers deep waits at least 4 ms, as in browsers. Without that a
  // zero-delay loop never lets time move on.
  let nesting = 0;
  const timer = (fn, delay, args, repeat) => {
    const id = globalThis.__dormerSeq++, level = nesting + 1;
    const wait = Math.max(level > 5 ? 4 : repeat ? 1 : 0, Number(delay) || 0);
    globalThis.__dormerTimers.push({ id, fn, args, level, at: globalThis.__dormerClockMs + wait, interval: repeat ? wait : null });
    return id;
  };
  globalThis.setTimeout = (fn, delay, ...args) => timer(fn, delay, args, false);
  globalThis.setInterval = (fn, delay, ...args) => timer(fn, delay, args, true);
  globalThis.clearTimeout = globalThis.clearInterval = (id) => {
    globalThis.__dormerTimers = globalThis.__dormerTimers.filter(t => t.id !== id);
  };
  globalThis.requestAnimationFrame = (fn) => {
    const id = globalThis.__dormerSeq++;
    frames.set(id, fn);
    return id;
  };
  globalThis.cancelAnimationFrame = (id) => {
    frames.delete(id);
  };

  function storage() {
    const values = new Map();
    return {
      get length() { return values.size; },
      key: i => Array.from(values.keys())[i] ?? null,
      getItem: k => values.get(String(k)) ?? null,
      setItem: (k,v) => { values.set(String(k), String(v)); },
      removeItem: k => { values.delete(String(k)); },
      clear: () => values.clear(),
    };
  }
  globalThis.localStorage = storage();
  globalThis.sessionStorage = storage();


  // Mutate detached subtrees in JS. Only a structural change to a connected
  // parent emits markup. Text and style changes keep the native node alive.
  const dirty = new Set();
  let modulePreload = false, ready = 'complete';
  const htmlNS = 'http://www.w3.org/1999/xhtml';
  const voidTags = new Set('area base br col embed hr img input link meta param source track wbr'.split(' '));
  const rawTags = new Set('style script xmp iframe noembed noframes noscript plaintext'.split(' '));
  const escape = s => s.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');
  const attr = s => escape(s).replaceAll('"', '&quot;');
  const validateName = name => {
    const value = String(name);
    if (!value || /[\s"'<>/=\0]/.test(value)) throw new Error('Invalid DOM name');
    return value;
  };
  const listeners = new WeakMap();
  function addEventListener(type, fn, options = false) {
    if (!fn || options?.signal?.aborted) return;
    const target = this ?? globalThis;
    const capture = typeof options === 'boolean' ? options : !!options?.capture;
    const map = listeners.get(this ?? globalThis) || new Map();
    const list = map.get(type) || [];
    if (!list.some(l => l.fn === fn && l.capture === capture)) {
      const entry = {fn, capture, once: !!options?.once};
      if (options?.signal) {
        const remove = () => removeEventListener.call(target, type, fn, capture);
        options.signal.addEventListener('abort', remove, {once:true});
        entry.unlink = () => options.signal.removeEventListener('abort', remove);
      }
      list.push(entry);
    }
    map.set(type, list);
    listeners.set(this ?? globalThis, map);
  }
  function removeEventListener(type, fn, options = false) {
    const capture = typeof options === 'boolean' ? options : !!options?.capture;
    const map = listeners.get(this ?? globalThis);
    if (map?.has(type)) map.set(type, map.get(type).filter(l => {
      if (l.fn !== fn || l.capture !== capture) return true;
      l.unlink?.();
      return false;
    }));
  }
  class Event {
    constructor(type, options = {}) {
      this.type = String(type);
      this.timeStamp = performance.now();
      this.bubbles = !!options.bubbles;
      this.cancelable = !!options.cancelable;
      this.isTrusted = this.defaultPrevented = false;
      this.eventPhase = 0;
      this.target = this.currentTarget = null;
    }
    preventDefault() { if (this.cancelable) this.defaultPrevented = true; }
    stopPropagation() { this.cancelBubble = true; }
    stopImmediatePropagation() { this.stopped = this.cancelBubble = true; }
  }
  class CustomEvent extends Event {
    constructor(type, options = {}) {
      super(type, options);
      this.detail = options.detail ?? null;
    }
  }
  function dispatchEvent(event) {
    if (!(event instanceof Event) || event.eventPhase !== 0) throw new TypeError('Invalid event');
    const target = this ?? globalThis;
    const {type} = event;
    const path = [];
    for (let n = target; n; n = n.parentNode) path.push(n);
    if (path.at(-1) === document) path.push(globalThis);
    event.target = target;
    dispatch: for (const capture of [true, false]) {
      for (const node of capture ? [...path].reverse() : path) {
        if (!event.bubbles && !capture && node !== target) break;
        event.currentTarget = node;
        event.eventPhase = node === target ? 2 : capture ? 1 : 3;
        for (const l of [...(listeners.get(node)?.get(type) || [])]) {
          if (l.capture !== capture) continue;
          if (l.once) removeEventListener.call(node, type, l.fn, capture);
          try {
            if (typeof l.fn === 'function') l.fn.call(node, event);
            else l.fn.handleEvent?.(event);
          } catch (error) {
            console.error(error);
            if (event.payload instanceof Error) console.error(event.payload);
          }
          if (event.stopped) break;
        }
        if (!capture && !event.stopped) {
          const code = node.getAttribute?.('on' + type);
          if (code) new Function('event', code).call(node, event);
          else if (typeof node['on' + type] === 'function') node['on' + type](event);
        }
        if (event.cancelBubble) break dispatch;
      }
    }
    event.currentTarget = null;
    event.eventPhase = 0;
    event.cancelBubble = event.stopped = false;
    return !event.defaultPrevented;
  }
  function fire(target, type, detail) {
    const event = new CustomEvent(type, {detail, bubbles: true, cancelable: true});
    event.isTrusted = !!detail?.isTrusted;
    event.data = detail?.data;
    event.button = 0;
    return target.dispatchEvent(event);
  }

  globalThis.queueMicrotask = callback => { Promise.resolve().then(callback); };
  const observers = new WeakMap();
  globalThis.MutationObserver = class MutationObserver {
    constructor(callback) {
      if (typeof callback !== 'function') throw TypeError('Expected callback');
      this.callback = callback;
      this.targets = new Set();
      this.records = [];
    }
    observe(target, options = {}) {
      if (!(target instanceof Node)) throw TypeError('Expected Node');
      const filters = {...options};
      filters.attributes ??= !!(filters.attributeFilter || filters.attributeOldValue);
      filters.characterData ??= !!filters.characterDataOldValue;
      if (!filters.childList && !filters.attributes && !filters.characterData) throw TypeError('Expected mutation types');
      const subscriptions = observers.get(target) || new Map();
      subscriptions.set(this, filters);
      observers.set(target, subscriptions);
      this.targets.add(target);
    }
    disconnect() {
      for (const target of this.targets) observers.get(target)?.delete(this);
      this.targets.clear();
      this.records = [];
    }
    takeRecords() { return this.records.splice(0); }
    enqueue(record) {
      if (!this.records.length) queueMicrotask(() => {
        if (this.records.length) this.callback(this.takeRecords(), this);
      });
      this.records.push(record);
    }
  };
  // Until the next seed, lookups must follow the script's own tree. Text never affects them.
  // `ids` is built on the first ID lookup and kept current, so scripts can look up as they build.
  let live = null, snapshot = null, ids = null, moved = false, changed = false;
  function touch(structure) {
    snapshot = null;
    changed = true;
    if (structure) { live = null; moved = true; }
  }
  const isElement = node => node.nodeType === 1;
  function mutation(target, type, fields) {
    if (type === 'attributes') {
      touch(false);
      if (ids && fields.attributeName === 'id') addId(target);
    } else if (fields.addedNodes?.some(isElement) || fields.removedNodes?.some(isElement)) {
      touch(true);
      if (ids && fields.addedNodes && target.isConnected) descendants(fields.addedNodes.filter(isElement)).forEach(addId);
    }
    let notified;
    for (let node=target; node; node=node.parentNode) {
      const subscriptions = observers.get(node);
      if (!subscriptions) continue;
      for (const [observer, opts] of subscriptions) {
        if (notified?.has(observer) || !opts[type] || (node !== target && !opts.subtree)) continue;
        if (type === 'attributes' && opts.attributeFilter && !opts.attributeFilter.includes(fields.attributeName)) continue;
        (notified ||= new Set()).add(observer);
        const old = type === 'attributes' ? opts.attributeOldValue : opts.characterDataOldValue;
        observer.enqueue({type, target, addedNodes:[], removedNodes:[], attributeName:null, ...fields,
          oldValue:old ? fields.oldValue ?? null : null});
      }
    }
  }

  class EventTarget {}
  Object.assign(EventTarget.prototype, {addEventListener, removeEventListener, dispatchEvent});
  class DOMException extends Error {
    constructor(message, name = 'Error') { super(message); this.name = name; }
  }
  globalThis.structuredClone = (value, {transfer} = {}) => {
    const unsupported = () => { throw new DOMException('Unsupported clone value', 'DataCloneError'); };
    if (transfer?.length) unsupported();
    const seen = new Map();
    function copy(v) {
      if (typeof v === 'function' || typeof v === 'symbol' || v instanceof Node) unsupported();
      if (!v || typeof v !== 'object') return v;
      if (seen.has(v)) return seen.get(v);
      let out;
      if (v instanceof ArrayBuffer) out = v.slice(0);
      else if (ArrayBuffer.isView(v)) out = new v.constructor(copy(v.buffer), v.byteOffset, v instanceof DataView ? v.byteLength : v.length);
      else if (v instanceof Date) out = new Date(+v);
      else if (v instanceof RegExp) out = new RegExp(v.source,v.flags);
      else if (v instanceof Map) out = new Map();
      else if (v instanceof Set) out = new Set();
      else if (Array.isArray(v)) out = new Array(v.length);
      else if (Object.prototype.toString.call(v) === '[object Object]') out = {};
      else unsupported();
      seen.set(v, out);
      if (v instanceof Map) {
        for (const [key,item] of v) out.set(copy(key), copy(item));
      } else if (v instanceof Set) {
        for (const item of v) out.add(copy(item));
      } else if (Array.isArray(v) || Object.getPrototypeOf(out) === Object.prototype) {
        for (const [key,item] of Object.entries(v)) {
          Object.defineProperty(out, key, {value:copy(item), enumerable:true, writable:true, configurable:true});
        }
      }
      return out;
    }
    return copy(value);
  };
  class AbortSignal extends EventTarget {
    aborted = false;
    reason = undefined;
    throwIfAborted() { if (this.aborted) throw this.reason; }
    static abort(reason) {
      const controller = new AbortController();
      controller.abort(reason);
      return controller.signal;
    }
    static timeout(ms) {
      if (!Number.isSafeInteger(ms) || ms < 0) throw RangeError('Invalid abort timeout');
      const controller = new AbortController();
      setTimeout(() => controller.abort(new DOMException('Timed out', 'TimeoutError')), ms);
      return controller.signal;
    }
  }
  class AbortController {
    signal = new AbortSignal();
    abort(reason = new DOMException('Aborted', 'AbortError')) {
      if (this.signal.aborted) return;
      this.signal.aborted = true;
      this.signal.reason = reason;
      this.signal.dispatchEvent(new Event('abort'));
    }
  }
  class Node extends EventTarget {
    constructor(type) {
      super();
      this.nodeType = type;
      this.parentNode = null;
      this.childNodes = [];
    }
    get ownerDocument() { return this.nodeType === 9 ? null : document; }
    get parentElement() { return this.parentNode?.nodeType === 1 ? this.parentNode : null; }
    get firstChild() { return this.childNodes[0] || null; }
    get lastChild() { return this.childNodes.at(-1) || null; }
    get nextSibling() { return beside(this, 1, false); }
    get previousSibling() { return beside(this, -1, false); }
    get nextElementSibling() { return beside(this, 1, true); }
    get previousElementSibling() { return beside(this, -1, true); }
    get children() { return this.childNodes.filter(isElement); }
    get firstElementChild() { return this.children[0] || null; }
    get lastElementChild() { return this.children.at(-1) || null; }
    get childElementCount() { return this.children.length; }
    hasChildNodes() { return this.childNodes.length > 0; }
    getRootNode() {
      let n = this;
      while (n.parentNode) n = n.parentNode;
      return n;
    }
    get isConnected() { return this.getRootNode() === document; }
    contains(child) {
      for (let n = child; n; n = n.parentNode) if (n === this) return true;
      return false;
    }
    appendChild(child) { return this.insertBefore(child, null); }
    insertBefore(child, ref) {
      if (!(child instanceof Node) || child.contains(this)) throw new Error('Invalid child');
      if (ref != null && ref.parentNode !== this) throw new Error('Invalid reference');
      if (child === ref) return child;
      if (child.nodeType === 11) {
        for (const node of [...child.childNodes]) this.insertBefore(node, ref);
        return child;
      }
      child.remove();
      this.childNodes.splice(ref ? this.childNodes.indexOf(ref) : this.childNodes.length, 0, child);
      child.parentNode = this;
      mutation(this, 'childList', {addedNodes:[child]});
      if (this.key) dirty.add(this);
      return child;
    }
    remove() { this.parentNode?.removeChild(this); }
    removeChild(child) {
      if (child.parentNode !== this) throw new Error('Node is not a child');
      this.childNodes.splice(this.childNodes.indexOf(child), 1);
      child.parentNode = null;
      mutation(this, 'childList', {removedNodes:[child]});
      if (this.key) dirty.add(this);
      return child;
    }
    replaceChild(child, old) {
      this.insertBefore(child, old);
      return child === old ? old : this.removeChild(old);
    }
    append(...nodes) { place(this, 'beforeend', nodes); }
    prepend(...nodes) { place(this, 'afterbegin', nodes); }
    before(...nodes) { place(this, 'beforebegin', nodes); }
    after(...nodes) { place(this, 'afterend', nodes); }
    replaceWith(...nodes) {
      place(this, 'beforebegin', nodes);
      if (!nodes.includes(this)) this.remove();
    }
    cloneNode(deep = false) {
      const copy = new this.constructor(this.nodeType === 3 ? this.data : this.localName, this.namespaceURI);
      if (this.attrs) Object.assign(copy.attrs, this.attrs);
      if (deep) for (const child of this.childNodes) copy.appendChild(child.cloneNode(true));
      return copy;
    }
    replaceChildren(...nodes) {
      if (nodes.some(n => n instanceof Node && n.contains(this))) throw Error('Invalid child');
      // DOM arguments are moves. A repeated node occupies only its last position.
      let addedNodes = nodes.map(n => n instanceof Node ? n : new Text(n));
      if (addedNodes.length > 1 || addedNodes[0]?.nodeType === 11) {
        const fragment = new DocumentFragment();
        for (const child of addedNodes) fragment.appendChild(child);
        addedNodes = fragment.childNodes;
      } else if (addedNodes[0]?.parentNode !== this) addedNodes[0]?.remove();
      const removedNodes = deferred(this) ? [] : this.childNodes;
      for (const child of removedNodes) child.parentNode = null;
      this.childNodes = addedNodes;
      for (const child of addedNodes) child.parentNode = this;
      mutation(this, 'childList', {addedNodes:[...addedNodes], removedNodes});
      if (this.key) dirty.add(this);
    }
    get textContent() { return this.childNodes.map(n => n.textContent).join(''); }
    set textContent(value) {
      const text = String(value ?? '');
      if (!text && !deferred(this) && !this.childNodes.length) return;
      this.replaceChildren(...(text ? [text] : []));
      dirty.delete(this);
      this.emit('set_text', {value: text});
    }
    emit(op, fields) {
      if (this.key && this.isConnected) globalThis.__dormerOps.push({op, key: this.key, ...fields});
    }
    toJSON() { return {}; }
  }
  class Text extends Node {
    constructor(value) { super(3); this._text = String(value); }
    get data() { return this._text; }
    set data(value) { this.nodeValue = value; }
    get nodeName() { return '#text'; }
    get nodeValue() { return this.data; }
    set nodeValue(value) {
      const oldValue = this._text;
      this._text = String(value);
      mutation(this, 'characterData', {oldValue});
      const parent = this.parentNode;
      if (parent?.childNodes.length === 1) parent.emit('set_text', {value: this.data});
      else if (parent?.key) dirty.add(parent);
    }
    get textContent() { return this.data; }
    set textContent(value) { this.nodeValue = value; }
    get outerHTML() { return escape(this.data); }
  }
  class DocumentFragment extends Node {
    constructor() { super(11); }
  }
  // The sibling one step before or after, optionally the nearest element.
  function beside(node, step, element) {
    const list = node.parentNode?.childNodes || [];
    for (let i = list.indexOf(node) + step; list[i]; i += step) if (!element || list[i].nodeType === 1) return list[i];
    return null;
  }
  // Put nodes or text at one of the four places around or inside a node.
  function place(node, where, nodes) {
    const inside = where === 'afterbegin' || where === 'beforeend';
    const parent = inside ? node : node.parentNode;
    let ref = {beforebegin:node, afterbegin:node.firstChild, beforeend:null, afterend:node.nextSibling}[where];
    if (ref === undefined) throw new SyntaxError('Invalid position');
    // Anchor at a sibling that will not itself be moved by this call.
    while (ref && nodes.includes(ref)) ref = ref.nextSibling;
    for (const item of parent ? nodes : []) parent.insertBefore(item instanceof Node ? item : new Text(item), ref);
  }
  const cssName = prop => String(prop).replace(/[A-Z]/g, m => '-' + m.toLowerCase());
  // Children a script has not looked at stay where they are: style and script text in the engine,
  // and markup from innerHTML as text. Either can be megabytes. Reading childNodes loads them.
  const held = new Set();
  const deferred = el => el.raw != null || held.has(el);
  function defer(el, load) {
    const settle = value => {
      held.delete(el);
      el.raw = undefined;
      Object.defineProperty(el, 'childNodes', {value, writable:true, enumerable:true, configurable:true});
      return value;
    };
    Object.defineProperty(el, 'childNodes', {set:settle, enumerable:true, configurable:true, get: () => settle(load())});
  }
  function hold(el) {
    held.add(el);
    defer(el, () => {
      const text = new Text(globalThis.__dormerText(el.domId));
      text.parentNode = el;
      return [text];
    });
  }
  // A tree for the engine: text, or [tag, attributes, children, ID]. An HTML parser could rearrange
  // markup. The ID names the engine's own node for an element it already has, so that node moves
  // with the element. Children are an array, unparsed markup, or that ID while the engine holds the text.
  const childTree = el => held.has(el) ? el.domId : el.raw ?? el.childNodes.map(n =>
    n.nodeType === 3 ? n.data : [validateName(n.localName), n.attrs, childTree(n), n.domId]);
  const readable = node => node.nodeType === 3 ? node.data : node.childNodes
    .filter(n => n.localName !== 'style' && n.localName !== 'script').map(readable).join('');
  function classListOf(el) {
    const tokens = () => new Set(el.className.split(/\s+/).filter(Boolean));
    const change = (add, names) => {
      const list = tokens();
      for (const name of names) {
        if (!name || /\s/.test(name)) throw Error('Invalid class token');
        if (add) list.add(name);
        else list.delete(name);
      }
      const next = [...list].join(' ');
      if (el.className !== next) el.className = next;
    };
    return {
      contains: name => tokens().has(name),
      add: (...names) => change(true, names),
      remove: (...names) => change(false, names),
      toggle(name, force = !tokens().has(name)) { change(force, [name]); return !!force; },
      [Symbol.iterator]: () => tokens().values(),
    };
  }
  // Split at top-level semicolons. Strings, comments, escapes and brackets can contain them.
  function declarations(text) {
    const values = new Map();
    const tokens = /\/\*[^]*?\*\/|"(?:\\[^]|[^"\\])*"|'(?:\\[^]|[^'\\])*'|url\(\s*[^"'\s][^)]*\)|\\[^]|[^]/gi;
    let part = '', depth = 0;
    const end = () => {
      const colon = part.indexOf(':'), value = part.slice(colon + 1).trim();
      const name = part.slice(0, colon).trim();
      if (colon > 0 && value) put(values, name.startsWith('--') ? name : name.toLowerCase(), value);
      part = '';
    };
    for (const [token] of text.matchAll(tokens)) {
      if (token.startsWith('/*')) continue;
      if (token === ';' && !depth) { end(); continue; }
      if ('([{'.includes(token)) depth++;
      else if (')]}'.includes(token)) depth = Math.max(0, depth - 1);
      part += token;
    }
    end();
    return values;
  }
  // The last write wins over an earlier shorthand, as in the native style attribute.
  function put(values, name, value) {
    values.delete(name);
    if (value) values.set(name, value);
  }
  function styleOf(element) {
    let source = null, values;
    const current = () => {
      const text = element.getAttribute('style') || '';
      if (text !== source) values = declarations(source = text);
      return values;
    };
    const read = name => (current().get(name) || '').replace(/\s*!\s*important$/i, '');
    function setProperty(name, value) {
      const oldValue = element.getAttribute('style');
      value = String(value);
      put(current(), name, value.trim());
      element.attrs.style = source = [...values].map(([k, v]) => k + ':' + v).join(';');
      mutation(element, 'attributes', {attributeName:'style', oldValue});
      element.emit('set_style', { prop:name, value });
    }
    const getPropertyValue = name => read(String(name));
    function removeProperty(name) {
      const previous = getPropertyValue(name);
      setProperty(name, '');
      return previous;
    }
    return new Proxy({setProperty, getPropertyValue, removeProperty}, {
      set(_, name, value) {
        if (name === 'cssText') element.setAttribute('style', value);
        else setProperty(cssName(name), value);
        return true;
      },
      get(api, name) {
        if (name === 'cssText') return element.getAttribute('style') || '';
        return api[name] || (typeof name === 'string' ? read(cssName(name)) : undefined);
      },
    });
  }
  class Element extends Node {
    constructor(tag, ns = htmlNS) {
      super(1);
      this.localName = validateName(tag);
      this.namespaceURI = ns;
      this.attrs = Object.create(null);
    }
    get tagName() { return this.namespaceURI === htmlNS ? this.localName.toUpperCase() : this.localName; }
    get nodeName() { return this.tagName; }
    get className() { return this.attrs.class || ''; }
    set className(value) { this.setAttribute('class', value); }
    get classList() { return this.tokens ||= classListOf(this); }
    get dataset() {
      return this.datasetView ||= new Proxy(Object.create(null), {
        get: (_, key) => this.getAttribute('data-' + cssName(key)) ?? undefined,
        set: (_, key, value) => { this.setAttribute('data-' + cssName(key), value); return true; },
        deleteProperty: (_, key) => { this.removeAttribute('data-' + cssName(key)); return true; },
      });
    }
    // A text area and an option without a value hold it as text. A select reads its options.
    get value() {
      const tag = this.localName;
      if (tag === 'textarea') return this.textContent;
      if (this.attrs.value != null) return this.attrs.value;
      if (tag === 'option') return this.textContent.trim();
      if (tag !== 'select') return '';
      const options = descendants(this.children).filter(n => n.localName === 'option');
      return (options.find(n => n.hasAttribute('selected')) || options[0])?.value ?? '';
    }
    set value(value) {
      if (this.localName === 'textarea') this.textContent = value;
      else this.setAttribute('value', value);
    }
    get relList() {
      return {
        contains: value => this.rel.split(/\s+/).includes(value),
        supports: value => this.localName === 'link' && value === 'modulepreload' && modulePreload,
      };
    }
    get innerText() { return readable(this); }
    set innerText(value) { this.textContent = value; }
    get style() { return this.styles ||= styleOf(this); }
    set style(value) { this.setAttribute('style', value); }
    getAttributeNames() { return Object.keys(this.attrs); }
    getAttribute(name) { return this.attrs[String(name).toLowerCase()] ?? null; }
    hasAttribute(name) { return this.getAttribute(name) !== null; }
    toggleAttribute(name, force = !this.hasAttribute(name)) {
      if (force && !this.hasAttribute(name)) this.setAttribute(name, '');
      else if (!force) this.removeAttribute(name);
      return !!force;
    }
    setAttribute(name, value) {
      name = validateName(name).toLowerCase();
      const oldValue = this.getAttribute(name);
      this.attrs[name] = String(value);
      mutation(this, 'attributes', {attributeName:name, oldValue});
      this.emit('set_attr', { name, value: this.attrs[name] });
    }
    setAttributeNS(_, name, value) { this.setAttribute(name, value); }
    removeAttribute(name) {
      name = String(name).toLowerCase();
      if (!this.hasAttribute(name)) return;
      const oldValue = this.attrs[name];
      delete this.attrs[name];
      mutation(this, 'attributes', {attributeName:name, oldValue});
      this.emit('remove_attr', {name});
    }
    get innerHTML() {
      const literal = rawTags.has(this.localName);
      return this.raw ?? this.childNodes.map(n => literal && n.nodeType === 3 ? n.data : n.outerHTML).join('');
    }
    set innerHTML(value) {
      this.replaceChildren();
      if (value === '') return;
      this.raw = String(value);
      defer(this, () => parseMarkup(this));
      ids = null;
      touch(true);
    }
    get outerHTML() {
      const attrs = Object.entries(this.attrs).map(([k,v]) => ' ' + validateName(k) + '="' + attr(v) + '"').join('');
      const tag = validateName(this.localName);
      const start = '<' + tag + attrs + '>';
      return voidTags.has(tag) ? start : start + this.innerHTML + '</' + tag + '>';
    }
    getBoundingClientRect() {
      const box = this.box || {x:0, y:0, width:0, height:0};
      return {...box, left:box.x, top:box.y, right:box.x+box.width, bottom:box.y+box.height};
    }
    insertAdjacentElement(where, element) { place(this, String(where).toLowerCase(), [element]); return element; }
    insertAdjacentText(where, text) { place(this, String(where).toLowerCase(), [String(text)]); }
    insertAdjacentHTML(where, html) {
      where = String(where).toLowerCase();
      const inside = where === 'afterbegin' || where === 'beforeend';
      const holder = new Element(inside ? this.localName : this.parentNode?.localName || 'div');
      holder.innerHTML = html;
      place(this, where, [...holder.childNodes]);
    }
    querySelectorAll(selector) { return matching(selector, this).filter(n => n !== this && this.contains(n)); }
    querySelector(selector) { return this.querySelectorAll(selector)[0] || null; }
    getElementsByTagName(tag) { return this.querySelectorAll(tag); }
    getElementsByClassName(name) { return this.querySelectorAll('.' + name); }
    matches(selector) { return matching(selector, this).includes(this); }
    closest(selector) {
      const found = new Set(matching(selector, this));
      for (let node = this; node; node = node.parentElement) if (found.has(node)) return node;
      return null;
    }
    focus() { document.activeElement = this; }
    click() { fire(this, 'click', {isTrusted:false}); }
  }

  // Properties that mirror an attribute, on the elements that have them in a browser.
  // Elsewhere the name is the script's own to use.
  function mirror(props, get, set, tags) {
    tags &&= new Set(tags.split(' '));
    for (const prop of props.split(' ')) {
      const name = prop === 'htmlFor' ? 'for' : prop.toLowerCase();
      const own = (el, value) => Object.defineProperty(el, prop, {value, writable:true, enumerable:true, configurable:true});
      Object.defineProperty(Element.prototype, prop, {
        configurable: true,
        get() { return !tags || tags.has(this.localName) ? get(this, name) : undefined; },
        set(value) { !tags || tags.has(this.localName) ? set(this, name, value) : own(this, value); },
      });
    }
  }
  const text = [(el, name) => el.attrs[name] || '', (el, name, value) => el.setAttribute(name, value)];
  const flag = [(el, name) => el.hasAttribute(name), (el, name, on) => { el.toggleAttribute(name, !!on); }];
  const link = [(el, name) => el.hasAttribute(name) ? new URL(el.attrs[name], document.baseURI).href : '', text[1]];
  const controls = 'input button select textarea option optgroup fieldset';
  mirror('id title lang dir', ...text);
  mirror('hidden', ...flag);
  mirror('disabled', ...flag, controls + ' link');
  mirror('checked required readOnly multiple', ...flag, 'input select textarea');
  mirror('selected', ...flag, 'option');
  mirror('open', ...flag, 'details dialog');
  mirror('type name placeholder', ...text, controls + ' form a link script style meta iframe img ol');
  mirror('alt', ...text, 'img input area');
  mirror('rel target', ...text, 'a link area form base');
  mirror('htmlFor', ...text, 'label output');
  mirror('href', ...link, 'a link area base');
  mirror('src', ...link, 'img script iframe input source video audio embed track');

  class HTMLCanvasElement extends Element {
    // Scene has no canvas drawing contexts. Let feature detection take its fallback.
    getContext() { return null; }
  }

  // Markup stays text until a script reads the children. The same objects survive the commit.
  function parseMarkup(element) {
    const build = ([tag, attrs, children]) => {
      const node = new Element(tag);
      Object.assign(node.attrs, attrs);
      node.childNodes = attach(node, children);
      return node;
    };
    const attach = (parent, children) => children.map(item => {
      const child = typeof item === 'string' ? new Text(item) : build(item);
      child.parentNode = parent;
      return child;
    });
    const children = globalThis.__dormerParse?.(element.localName, element.raw);
    if (children == null) throw new Error('Markup exceeds the DOM limits');
    return attach(element, JSON.parse(children));
  }
  // The given elements and everything below them, in document order.
  function descendants(roots) {
    const found = [], stack = [...roots].reverse();
    for (let node; node = stack.pop();) {
      found.push(node);
      if (held.has(node)) continue;
      const children = node.childNodes;
      for (let i = children.length; i--;) if (children[i].nodeType === 1) stack.push(children[i]);
    }
    return found;
  }
  const elements = () => moved ? live ||= descendants(document.children) : globalThis.__dormerNodes;
  function addId(node) {
    const id = node.attrs.id;
    if (!id) return;
    const known = ids.get(id);
    if (known) known.add(node);
    else ids.set(id, new Set([node]));
  }
  // Entries can be stale, so each one is checked. Only duplicates need document order.
  function withId(id) {
    if (!ids) {
      ids = new Map();
      elements().forEach(addId);
    }
    const found = [...ids.get(id) || []].filter(n => n.attrs.id === id && n.isConnected);
    return found.length > 1 ? elements().filter(n => n.attrs.id === id) : found;
  }
  // Every element that matches in the tree `node` is in: the page, or a tree not attached yet.
  function matching(selector, node) {
    selector = String(selector);
    const top = node.getRootNode();
    const loose = top !== document;
    const all = loose ? descendants(top.nodeType === 1 ? [top] : top.children) : elements();
    const [, kind, name] = /^([#.]?)(-?[a-z_][\w-]*)$/i.exec(selector) || [];
    if (kind === '#') return loose ? all.filter(n => n.attrs.id === name) : withId(name);
    if (kind === '.') return all.filter(n => n.attrs.class?.includes(name) && n.classList.contains(name));
    if (name) return all.filter(n => n.localName === name.toLowerCase());
    let rows;
    if (loose || changed) {
      const index = new Map(all.map((n, i) => [n, i]));
      const list = () => JSON.stringify(all.map(n => [index.get(n.parentNode) ?? null, n.localName, n.attrs]));
      rows = loose ? list() : snapshot ||= list();
    }
    const matches = globalThis.__dormerSelect(selector, rows);
    if (!matches) throw new SyntaxError('Unsupported selector');
    if (rows) return matches.map(i => all[i]);
    const hits = new Set(matches);
    return all.filter(n => hits.has(n.domId));
  }
  const only = tag => globalThis.__dormerNodes.find(n => n.localName === tag && n.isConnected) ||
    elements().find(n => n.localName === tag) || null;
  class Document extends Node {
    constructor() { super(9); this.defaultView = globalThis; }
    get location() { return globalThis.location; }
    get baseURI() { return this.location.href; }
    getElementsByTagName(tag) {
      tag = String(tag).toLowerCase();
      return elements().filter(n => tag === '*' || n.localName === tag);
    }
    getElementsByClassName(name) { return matching('.' + name, this); }
    createDocumentFragment() { return new DocumentFragment(); }
    // The title is the text of the title element, so a change to the head carries it along.
    get title() { return only('title')?.textContent ?? globalThis.__dormerTitle; }
    set title(value) {
      globalThis.__dormerTitle = String(value);
      const title = only('title') || this.head?.appendChild(new Element('title'));
      if (title) title.textContent = value;
    }
    get readyState() { return ready; }
    get body() { return only('body'); }
    get head() { return only('head'); }
    get documentElement() { return only('html'); }
    getElementById(id) { return withId(String(id))[0] || null; }
    querySelector(selector) { return matching(selector, this)[0] || null; }
    querySelectorAll(selector) { return matching(selector, this); }
    createElement(tag) {
      tag = String(tag).toLowerCase();
      return tag === 'canvas' ? new HTMLCanvasElement(tag) : new Element(tag);
    }
    createElementNS(ns, tag) { return new Element(tag, ns); }
    createTextNode(text) { return new Text(text); }
  }
  function matchesMedia(term) {
    if (term === 'all' || term === 'screen') return true;
    const feature = /^\(\s*([\w-]+)\s*:\s*([\w.-]+)\s*\)$/.exec(term);
    if (!feature) return false;
    const [, key, value] = feature;
    if (key === 'prefers-color-scheme') return value === 'light';
    if (key === 'prefers-reduced-motion') return value === 'no-preference';
    if (key === 'orientation') return value === (innerWidth > innerHeight ? 'landscape' : 'portrait');
    if (!/^(min-|max-)?(width|height)$/.test(key) || !value.endsWith('px')) return false;
    const actual = key.endsWith('width') ? innerWidth : innerHeight;
    const target = Number(value.slice(0, -2));
    return key.startsWith('min-') ? actual >= target : key.startsWith('max-') ? actual <= target : actual === target;
  }
  globalThis.matchMedia = media => ({
    media,
    get matches() {
      return media.toLowerCase().split(',').some(query => query.trim().split(/\s+and\s+/).every(matchesMedia));
    }
  });
  globalThis.document = new Document();
  Object.assign(globalThis, {
    window: globalThis, self: globalThis, Node, Element, HTMLElement: Element, HTMLCanvasElement, Text, DocumentFragment,
    EventTarget, DOMException, AbortController, AbortSignal,
    HTMLIFrameElement: class extends Element {}, Event, CustomEvent, addEventListener, removeEventListener, dispatchEvent,
    navigator: {userAgent:'Scene', platform:'', onLine:false},
  });

  globalThis.__dormerSeed = (url, title, nodes, clockMs) => {
    globalThis.__dormerDocumentURL(url);
    globalThis.__dormerTitle = title;
    globalThis.__dormerClockMs = clockMs;
    const html = nodes.find(n => n.tag === 'html');
    modulePreload = !!html?.modulePreload;
    const viewport = html?.viewport;
    if (viewport) {
      globalThis.innerWidth = viewport.width;
      globalThis.innerHeight = viewport.height;
      globalThis.devicePixelRatio = viewport.dpr;
    }
    // Keep JS identity (including listeners and framework state) when native layout
    // assigns IDs and boxes to freshly attached nodes in document order.
    const byId = new Map();
    document._next = 0;
    document._parts = [];
    const unread = new Set(held);
    held.clear();
    // An element that left the page has no node in the engine now. Its old key names another.
    for (const el of globalThis.__dormerNodes) el.key = el.domId = el.box = undefined;
    for (const [i,n] of nodes.entries()) {
      const parent = byId.get(n.parentId) || document;
      while (parent.childNodes[parent._next]?.nodeType === 3) parent._next++;
      const prev = parent.childNodes[parent._next++];
      const el = prev?.localName === n.tag ? prev : new Element(n.tag);
      // A script that already read or wrote this text keeps its own nodes.
      const known = el === prev && el.raw == null && !unread.has(el);
      el._text = !n.textHeld ? 'listed' : known ? 'known' : 'held';
      el.parentNode = parent;
      el.key = n.key;
      el.domId = n.domId;
      el.box = n.box;
      if (el.raw != null) el.childNodes = [];
      el.attrs = Object.setPrototypeOf(n.attrs || {}, null);
      if (n.id) el.attrs.id = n.id;
      el._next = 0;
      el._parts = n.children ?? (n.text ? [n.text] : []);
      el._ordered = Array.isArray(n.children);
      if (!parent._ordered) parent._parts.push(el);
      byId.set(n.domId, el);
      // Release each metadata record as it is consumed.
      nodes[i] = el;
    }
    document.childNodes = document._parts;
    document._parts = null;
    globalThis.__dormerNodes = nodes;
    live = snapshot = ids = null;
    moved = changed = false;
    for (const el of nodes) {
      const parts = el._parts;
      el._parts = null;
      if (el._text === 'held') hold(el);
      if (el._text !== 'listed') continue;
      // Native parsing can coalesce adjacent text nodes. Keep framework-owned
      // text objects when the existing ordered content already matches.
      const current = [];
      for (const child of el.childNodes) {
        if (child.nodeType !== 3) current.push(child.domId);
        else if (typeof current.at(-1) === 'string') current[current.length - 1] += child.data;
        else current.push(child.data);
      }
      if (current.length === parts.length && current.every((v,j) => v === parts[j])) continue;
      for (let i=0; i<parts.length; i++) {
        const part = parts[i];
        const child = typeof part === 'string' ? new Text(part) : typeof part === 'number' ? byId.get(part) : part;
        if (!child) throw Error('Missing child in DOM seed');
        child.parentNode = el;
        parts[i] = child;
      }
      el.childNodes = parts;
    }
  };
  // The page's own scripts run with the document still loading. Then it hears both load events.
  globalThis.__dormerLoad = done => {
    ready = done ? 'interactive' : 'loading';
    if (!done) return;
    document.dispatchEvent(new Event('DOMContentLoaded', {bubbles:true}));
    ready = 'complete';
    try {
      const event = new Event('load');
      globalThis.dispatchEvent(event);
      const code = document.body?.getAttribute('onload');
      if (code) new Function('event', code).call(globalThis, event);
    } catch (error) {
      console.error(error);
    }
  };
  globalThis.__dormerDispatch = (key, type, detail) => {
    const target = globalThis.__dormerNodes.find(n => n.key === key);
    if (!target) throw Error('Stale event target');
    if (type === 'input') target.value = detail.value;
    fire(target, type, detail);
    if (type === 'input') fire(target, 'change', {isTrusted:detail.isTrusted});
  };

  globalThis.__dormerTick = (nowMs, frame = true) => {
    let fired = 0, deepest = 0;
    for (;;) {
      const timers = globalThis.__dormerTimers;
      let next = -1;
      for (let i = 0; i < timers.length; i++) {
        if (timers[i].at <= nowMs && (next < 0 || timers[i].at < timers[next].at ||
            (timers[i].at === timers[next].at && timers[i].id < timers[next].id))) next = i;
      }
      if (next < 0) break;
      if (++fired > 10000) throw RangeError('Timer budget exceeded');
      const t = timers[next];
      globalThis.__dormerClockMs = t.at;
      deepest = Math.max(deepest, nesting = t.level);
      if (t.interval == null) timers.splice(next, 1);
      else t.at += ++t.level > 5 ? Math.max(4, t.interval) : t.interval;
      if (typeof t.fn === 'function') t.fn(...t.args);
      else new Function(String(t.fn))();
      // Return to the engine for the microtask checkpoint between timer tasks.
      if (!frame) break;
    }
    globalThis.__dormerClockMs = nowMs;
    nesting = 0;
    for (const id of frame ? [...frames.keys()] : []) {
      if (!frames.has(id)) continue;
      const callback = frames.get(id);
      frames.delete(id);
      fired++;
      callback(nowMs);
    }
    // Promise callbacks run after this returns. They continue the timers that just fired.
    nesting = deepest;
    return fired;
  };

  globalThis.__dormerBegin = () => {
    rejections.clear();
    globalThis.__dormerOps = [];
    globalThis.__dormerConsole = [];
    dirty.clear();
    nesting = 0;
  };
  globalThis.__dormerDrain = (value, fired) => {
    for (const reason of rejections.values()) emitConsole('error', ['Unhandled promise rejection', reason]);
    rejections.clear();
    // The engine drops a removed element's text on commit, and a script can still put it back.
    for (const el of held) if (!el.isConnected) el.childNodes;
    for (const parent of dirty) {
      // A dirty ancestor's tree already holds this node. Its patch would reuse arena ids first.
      let p = parent.parentNode;
      while (p && !dirty.has(p)) p = p.parentNode;
      if (!p && parent.isConnected) parent.emit('set_children', {value:childTree(parent)});
    }
    dirty.clear();
    const ops = globalThis.__dormerOps.splice(0);
    const console = globalThis.__dormerConsole.splice(0);
    const next_timer_ms = globalThis.__dormerTimers.reduce((at, timer) => Math.min(at, timer.at), Infinity);
    return JSON.stringify({ value: value === undefined ? null : value, ops, console, timers_fired: fired || 0, next_timer_ms });
  };
})();
