(() => {
  function encode(value) {
    return encodeURIComponent(value.toWellFormed()).replaceAll('%20', '+')
      .replace(/[!'()~]/g, c => '%' + c.charCodeAt(0).toString(16).toUpperCase());
  }

  class URLSearchParams {
    constructor(input = '') {
      if (typeof input === 'string') {
        const pairs = __dormerParams(input.replace(/^\?/, ''));
        if (!pairs) throw new RangeError('Query exceeds URL limit');
        this.pairs = JSON.parse(pairs);
      } else {
        const pairs = input[Symbol.iterator] ? Array.from(input) : Object.entries(input);
        this.pairs = pairs.map(pair => {
          if (pair.length !== 2) throw new TypeError('Expected pairs');
          return [String(pair[0]), String(pair[1])];
        });
      }
    }
    get size() { return this.pairs.length; }
    get(key) { return this.pairs.find(([k]) => k === String(key))?.[1] ?? null; }
    getAll(key) { return this.pairs.filter(([k]) => k === String(key)).map(([,v]) => v); }
    has(key) { return this.get(key) !== null; }
    append(key, value) { this.pairs.push([String(key),String(value)]); }
    delete(key) { this.pairs = this.pairs.filter(([k]) => k !== String(key)); }
    set(key, value) {
      const index = this.pairs.findIndex(([k]) => k === String(key));
      this.delete(key);
      this.pairs.splice(index < 0 ? this.size : index, 0, [String(key),String(value)]);
    }
    sort() { this.pairs.sort(([a],[b]) => a < b ? -1 : a > b ? 1 : 0); }
    *entries() { for (const [k,v] of this.pairs) yield [k,v]; }
    *keys() { for (const [k] of this.pairs) yield k; }
    *values() { for (const [,v] of this.pairs) yield v; }
    [Symbol.iterator]() { return this.entries(); }
    forEach(fn, owner) { for (const [k,v] of this.pairs) fn.call(owner, v, k, this); }
    toString() { return this.pairs.map(([k,v]) => encode(k) + '=' + encode(v)).join('&'); }
  }

  class URL {
    constructor(input, base) {
      const data = __dormerURL(String(input), base == null ? null : String(base));
      if (!data) throw new TypeError('Invalid or oversized URL');
      const {href, search, hash, ...parts} = JSON.parse(data);
      Object.assign(this, parts);
      this.prefix = href.slice(0, href.length - search.length - hash.length);
      this.search = search;
      this.hash = hash;
    }
    get href() { return this.prefix + this.search + this.hash; }
    get search() { return this.params ? (this.params.size ? '?' + this.params : '') : this.query; }
    set search(value) {
      this.query = value && !value.startsWith('?') ? '?' + value : value;
      this.params = null;
    }
    get searchParams() { return this.params ||= new URLSearchParams(this.query); }
    toString() { return this.href; }
    toJSON() { return this.href; }
  }
  // Local response values support in-memory routers. No network access.
  const headerName = value => {
    const name = String(value).toLowerCase();
    if (!/^[a-z0-9!#$%&'*+.^_|~-]+$/.test(name)) throw TypeError('Invalid header name');
    return name;
  };
  class Headers {
    constructor(init = []) {
      this.map = new Map();
      for (const [k,v] of init[Symbol.iterator] ? init : Object.entries(init)) this.append(k,v);
    }
    get(k) { return this.map.get(headerName(k)) ?? null; }
    has(k) { return this.map.has(headerName(k)); }
    set(k,v) {
      if (/[\r\n\0]/.test(String(v))) throw TypeError('Invalid header value');
      this.map.set(headerName(k), String(v).trim());
    }
    append(k,v) { this.set(k, this.has(k) ? this.get(k) + ', ' + v : v); }
    delete(k) { this.map.delete(headerName(k)); }
    entries() { return this.map.entries(); }
    keys() { return this.map.keys(); }
    values() { return this.map.values(); }
    [Symbol.iterator]() { return this.entries(); }
    forEach(fn, owner) { for (const [k,v] of this) fn.call(owner, v, k, this); }
  }
  class Response {
    constructor(body = null, {status=200, statusText='', headers} = {}) {
      if (!Number.isInteger(status) || status < 200 || status > 599) throw RangeError('Invalid status');
      if (body !== null && [204,205,304].includes(status)) throw TypeError('Unexpected response body');
      this.status = status;
      this.statusText = String(statusText);
      this.headers = new Headers(headers);
      this.bodyUsed = false;
      if (typeof body === 'string') {
        if (!this.headers.has('content-type')) this.headers.set('content-type', 'text/plain;charset=UTF-8');
        this.bytes = new TextEncoder().encode(body);
      } else if (ArrayBuffer.isView(body)) {
        this.bytes = new Uint8Array(body.buffer, body.byteOffset, body.byteLength).slice();
      } else if (body instanceof ArrayBuffer) this.bytes = new Uint8Array(body.slice(0));
      else if (body !== null) throw TypeError('Expected a string or bytes');
    }
    get ok() { return this.status >= 200 && this.status < 300; }
    get body() {
      if (this.bytes) throw Error('Streaming responses are unsupported');
      return null;
    }
    async arrayBuffer() {
      if (this.bodyUsed) throw TypeError('Response body already consumed');
      if (!this.bytes) return new ArrayBuffer(0);
      this.bodyUsed = true;
      return this.bytes.buffer.slice(0);
    }
    async text() { return new TextDecoder().decode(await this.arrayBuffer()); }
    async json() { return JSON.parse(await this.text()); }
    clone() {
      if (this.bodyUsed) throw TypeError('Response body already consumed');
      return new Response(this.bytes ?? null, this);
    }
  }
  Object.assign(globalThis, {URL, URLSearchParams, Headers, Response});

  // The host still owns navigation. Only same-document state is kept here.
  let documentURL, current, entries, index;
  globalThis.__dormerDocumentURL = url => {
    if (documentURL === url) return;
    documentURL = url;
    current = new URL(url);
    entries = [{href:current.href, state:null}];
    index = 0;
  };
  globalThis.__dormerDocumentURL('about:blank');
  const location = {
    toString: () => current.href,
    reload() { throw Error('Page reload requires the host preview_reload command'); },
  };
  for (const key of ['href','protocol','hostname','host','port','pathname','search','hash','origin']) {
    Object.defineProperty(location, key, {get:() => current[key]});
  }
  Object.defineProperty(globalThis, 'location', {value:location});
  function show(entry) {
    if (current.href === entry.href) return;
    current = new URL(entry.href);
    globalThis.__dormerOps.push({op:'history', value:current.href});
  }
  function change(replace, state, url) {
    const href = url == null ? current.href : new URL(url, current).href;
    if (!documentURL.startsWith('kit://app/') || !href.startsWith('kit://app/')) {
      throw Error('History requires the same kit://app/ origin');
    }
    const data = JSON.stringify(state ?? null);
    if (!data || data.length > 32768) throw RangeError('Expected small JSON history state');
    const entry = {href, state:JSON.parse(data)};
    if (!replace) {
      entries.length = index + 1;
      if (entries.length >= 128) entries.shift();
      index = entries.length;
    }
    entries[index] = entry;
    show(entry);
  }
  function go(delta) {
    if (!Number.isInteger(delta) || !delta) throw Error('Use host navigation to reload');
    setTimeout(() => {
      if (!entries[index + delta]) return;
      index += delta;
      show(entries[index]);
      const event = new Event('popstate');
      event.state = entries[index].state;
      window.dispatchEvent(event);
    }, 0);
  }
  globalThis.history = {
    get length() { return entries.length; },
    get state() { return entries[index].state; },
    pushState: (state, _, url) => change(false,state,url),
    replaceState: (state, _, url) => change(true,state,url),
    go, back: () => go(-1), forward: () => go(1),
  };
})();
