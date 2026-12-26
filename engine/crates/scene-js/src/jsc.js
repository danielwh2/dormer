(() => {
  const call = (name, ...args) => JSON.parse(__dormerHost(JSON.stringify([name, ...args]))) ?? undefined;
  for (const name of ['URL', 'Params', 'Graphemes', 'Locale', 'Location', 'DisplayName',
                      'Select', 'Text', 'Parse', 'Random']) {
    globalThis['__dormer' + name] = (...args) => call(name, ...args);
  }
  globalThis.__dormerEncode = text => new Uint8Array(call('Encode', text));
  globalThis.__dormerDecode = (bytes, fatal) => call('Decode', Array.from(bytes), fatal);

  // JavaScriptCore drains microtasks when control returns to the native caller.
  let current;
  globalThis.__dormerCapture = value => {
    const turn = current = {value};
    if (value instanceof Promise) {
      turn.value = {promise:'pending'};
      value.then(result => turn.value = result, error => turn.error = error);
    }
  };
  globalThis.__dormerFinish = tick => {
    const turn = current;
    current = null;
    if ('error' in turn) throw turn.error;
    return tick ? __dormerDrain(null, turn.value) : __dormerDrain(turn.value, 0);
  };
})();
