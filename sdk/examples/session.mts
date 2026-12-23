import { Session } from '../lib/index.mjs';

const session = new Session();
try {
  const titles = await Promise.all(['one', 'two'].map(async tabId => {
    await session.call('preview_open', {tabId, url: 'about:blank'});
    const { value } = await session.call('preview_evaluate', {
      tabId, expression: `document.title = ${JSON.stringify(tabId)}`,
    });
    await session.call('preview_close', {tabId});
    return value;
  }));
  console.log(titles.join(', '));
} finally {
  await session.close();
}
