const {app, BrowserWindow} = require('electron');
const readline = require('node:readline');
app.setPath('userData', process.env.DORMER_BENCH_PROFILE);
app.whenReady().then(async () => {
  const win = new BrowserWindow({width:800,height:450,useContentSize:true,show:false,
    webPreferences:{sandbox:true,contextIsolation:true,nodeIntegration:false}});
  const initial = process.env.DORMER_BENCH_URL;
  await win.loadURL(initial);
  if (initial === 'about:blank') {
    // An empty hidden renderer may have no composited surface at load time.
    await win.webContents.executeJavaScript(`
      document.body.style.background = 'white';
      new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))
    `);
  }
  const input = readline.createInterface({input:process.stdin});
  for await (const line of input) {
    if (line === 'quit') break;
    if (line !== 'capture') {
      await win.loadURL(JSON.parse(line).url);
      process.stdout.write(JSON.stringify({url:win.webContents.getURL()})+'\n');
      continue;
    }
    const image = await win.webContents.capturePage();
    const data = image.toPNG({scaleFactor:Number(process.env.DORMER_BENCH_SCALE)});
    process.stdout.write(JSON.stringify({data:data.toString('base64'),version:process.versions.electron})+'\n');
  }
  app.quit();
}).catch(error => { console.error(error); app.exit(1); });
