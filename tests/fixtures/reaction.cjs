'use strict';
const path = require('node:path');
const {pathToFileURL} = require('node:url');
const {createInterface} = require('node:readline');
const {chromium} = require(process.argv[2]);
const steps = Number(process.argv[4]);

async function run() {
  const browser = await chromium.launch({
    executablePath: process.argv[3],
    headless: true,
    args: ['--disable-background-networking', '--disable-sync', '--no-first-run', '--disable-extensions']
  });
  try {
    const page = await browser.newPage({
      offline: true, acceptDownloads: true, viewport: {width:1280, height:720},
      deviceScaleFactor: 1, colorScheme: 'light'
    });
    page.setDefaultTimeout(8000);
    const local = path.resolve(__dirname, '../../docs/reaction.html');
    await page.goto(pathToFileURL(local).href);
    await page.selectOption('#actor', 'other');
    await page.selectOption('#size', String(steps));
    const input = createInterface({input:process.stdin})[Symbol.asyncIterator]();
    await page.click('#start');
    await page.waitForFunction(() => document.getElementById('countdown').hidden);
    for (let i = 1; i <= steps; i++) {
      // Координаты приходят только из журнала виртуального драйвера.
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
      await page.screenshot({path:'view.png'});
      process.stdout.write('frame ' + i + '\n');
      const line = await input.next();
      if (line.done || !/^\d+ \d+$/.test(line.value)) throw new Error('Expected a point');
      const [x,y] = line.value.split(' ').map(Number);
      await page.mouse.click(x,y);
    }
    const file = page.waitForEvent('download');
    await page.click('#download');
    await (await file).saveAs(path.resolve('reaction.json'));
  } finally {
    await browser.close();
  }
}
run().catch(error => { console.error(error); process.exitCode = 1; });
