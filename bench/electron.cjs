const {app, BrowserWindow} = require('electron');
const readline = require('node:readline');
// The fastest settings found. BENCHMARKS.md lists the variants tried.
app.disableHardwareAcceleration();
app.commandLine.appendSwitch('disable-gpu-vsync');
app.commandLine.appendSwitch('disable-frame-rate-limit');
app.setPath('userData', process.env.DORMER_BENCH_PROFILE);
app.whenReady().then(async () => {
  // Offscreen windows default to 1x, which would draw a quarter of the pixels.
  const win = new BrowserWindow({width:800,height:450,useContentSize:true,show:false,
    webPreferences:{sandbox:true,contextIsolation:true,nodeIntegration:false,
      offscreen:{deviceScaleFactor:Number(process.env.DORMER_BENCH_SCALE)}}});
  win.webContents.setFrameRate(240);
  await win.loadURL(process.env.DORMER_BENCH_URL);
  win.webContents.debugger.attach('1.3');
  const input = readline.createInterface({input:process.stdin});
  for await (const line of input) {
    if (line === 'quit') break;
    if (line !== 'capture') {
      await win.loadURL(JSON.parse(line).url);
      process.stdout.write(JSON.stringify({url:win.webContents.getURL()})+'\n');
      continue;
    }
    const {data} = await win.webContents.debugger.sendCommand('Page.captureScreenshot', {format:'png',optimizeForSpeed:true});
    process.stdout.write(JSON.stringify({data,version:process.versions.electron})+'\n');
  }
  app.quit();
}).catch(error => { console.error(error); app.exit(1); });
