// bun tests/react.mjs /path/to/project-with-installed-react
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, readdirSync, readFileSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const app = resolve(process.argv[2] || '.');
const project = createRequire(join(app, 'package.json'));
const hexi = process.argv.includes('--hexi');
const executable = fileURLToPath(new URL('../build/dormer', import.meta.url));
const root = realpathSync(mkdtempSync(join(tmpdir(), 'dormer-react-')));
try {
  const source = join(root, 'source.js');
  const moduleId = name => JSON.stringify(project.resolve(name));
  writeFileSync(source, `
    import {createElement as h, useState} from ${moduleId('react')};
    import {createRoot} from ${moduleId('react-dom/client')};
    import {flushSync} from ${moduleId('react-dom')};
    ${hexi ? 'import {ComposerSurface} from '+JSON.stringify(join(app,'src/components/chat/ComposerSurface.tsx')) : ''}
    function Counter() {
      const [count, setCount] = useState(0);
      return h('section', null,
        h('button', {id: 'inc', onClick: () => setCount(n => n + 1)}, 'Clicks ' + count),
        count > 0 && h('p', {id: 'status'}, 'Active'));
    }
    const root = createRoot(document.getElementById('root'));
    const content = ${hexi ? `h(ComposerSurface.Shell, {id:'shell'},
      h(ComposerSurface.Main, {id:'composer'}, h(Counter)))` : 'h(Counter)'};
    flushSync(() => root.render(content));
  `);
  const build = await Bun.build({
    entrypoints: [source], target: 'browser', format: 'esm', minify: true,
    define: { 'process.env.NODE_ENV': '"production"' },
  });
  assert.equal(build.success, true, build.logs.join('\n'));
  await Bun.write(join(root, 'counter.js'), build.outputs[0]);
  rmSync(source);
  writeFileSync(join(root, 'entry.js'), 'import "./counter.js";');
  if (hexi) {
    const dist = join(app,'dist');
    const cssName = readdirSync(join(dist,'assets')).find(n => /^main-.*\.css$/.test(n));
    assert(cssName, 'Build the Hexi web assets before this test');
    const css = readFileSync(join(dist,'assets',cssName),'utf8');
    writeFileSync(join(root,'app.css'),css);
    for (const [,path] of css.matchAll(/url\(["']?\/((?:assets|fonts)\/[A-Za-z0-9._-]+\.(?:woff2|ttf|otf))["']?\)/g)) {
      mkdirSync(join(root,path.split('/')[0]),{recursive:true});
      copyFileSync(join(dist,path),join(root,path));
    }
  }
  writeFileSync(join(root, 'index.html'),
    '<!doctype html>' + (hexi ? '<link rel="stylesheet" href="./app.css">' : '') + '<div id="root"></div><script type="module" src="./entry.js"></script>');

  const commands = [];
  const request = (name, args = {}) => commands.push({name, arguments: args}) - 1;
  const query = tabId => request('scene_query', {tabId, selector: 'section > button#inc'});
  function click(tabId) {
    request('preview_act', {tabId, action: 'click', locator: '#inc'});
    request('clock_step', {tabId, mode: 'manual', frames: 1});
    return query(tabId);
  }
  const open = request('preview_open', {backend: 'scene', clock: 'manual', url: 'kit://app/', root});
  const shell = hexi ? request('scene_query', {selector:'#shell'}) : null;
  const initial = query('default');
  const before = request('scene_render');
  const once = click('default');
  const status = request('scene_query', {selector: 'section > p#status'});
  const after = request('scene_render');
  const fork = request('tab_fork', {newTabId: 'child'});
  const twice = click('child');
  const original = query('default');
  const childFrame = request('scene_render',{tabId:'child'});
  const originalFrame = request('scene_render');
  request('preview_close', {tabId: 'child'});
  request('preview_close');
  const run = spawnSync(executable, ['session'], {
    env: {...process.env, DORMER_SCENE_ROOT: root},
    maxBuffer: 32*1024*1024,
    input: commands.map(cmd => JSON.stringify(cmd)).join('\n') + '\n', encoding: 'utf8', timeout: 15000,
  });
  assert.equal(run.status, 0, String(run.error || run.stderr));
  const replies = run.stdout.trim().split('\n').map(line => JSON.parse(line));
  assert.equal(replies.length, commands.length);
  replies.forEach((reply, i) => assert(!reply.error, commands[i].name + ' failed: ' + JSON.stringify(reply)));
  assert.equal(replies[open].backend, 'scene');
  if (process.env.DORMER_SCENE_WORKER) assert.equal(replies[open].worker, true);
  if (hexi) {
    const box = replies[shell].nodes[0]?.box;
    assert.equal(box?.w,640,JSON.stringify(box));
    assert.equal(box.x,192);
    console.log('Hexi ComposerSurface mounted at 640 CSS pixels from production CSS.');
  }
  assert.equal(replies[initial].rasterized,false);
  assert.equal(replies[before].sceneId,replies[initial].sceneId);
  assert.equal(replies[after].sceneId,replies[once].sceneId);
  assert.notEqual(replies[before].screenshot.data, replies[after].screenshot.data);
  assert.notEqual(replies[childFrame].screenshot.data, replies[after].screenshot.data);
  assert.equal(replies[originalFrame].screenshot.data, replies[after].screenshot.data);
  assert.equal(replies[status].nodes[0]?.name, 'Active');
  assert.equal(replies[fork].forkedFrom, 'default');
  assert.deepEqual([initial, once, twice, original].map(i => replies[i].nodes[0]?.name),
    ['Clicks 0', 'Clicks 1', 'Clicks 2', 'Clicks 1']);
  console.log('React ' + project('react/package.json').version + ' mount, click and isolated fork passed.');
  if (hexi && process.argv.includes('--compare')) {
    const script = fileURLToPath(new URL('../bench/layout.py', import.meta.url));
    const check = spawnSync('python3', ['-B', script, '--react', root], {encoding:'utf8', timeout:30000});
    assert.equal(check.status, 0, check.stdout + String(check.error || check.stderr));
    console.log(check.stdout.trim());
  }
} finally {
  rmSync(root, {recursive: true, force: true});
}
