import { call } from '../lib/index.mjs';

function evaluate(url: string, expression: string): unknown {
  const tabId = 'demo';
  call('preview_open', { url, tabId });
  try {
    return call('preview_evaluate', { tabId, expression }).value;
  } finally {
    call('preview_close', { tabId });
  }
}

console.log(evaluate('about:blank', '6 * 7'));
