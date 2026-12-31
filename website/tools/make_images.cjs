// Makes public/share.png from share.html and public/apple-touch-icon.png from docs/brand/icon.svg.
// Run in website/, with a Playwright that is installed globally (the site has no dependency on it): NODE_PATH=$(npm root -g) node tools/make_images.cjs
const { chromium } = require("playwright");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { pathToFileURL } = require("node:url");

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage({ viewport: { width: 1200, height: 630 }, colorScheme: "light" });
  await page.goto(pathToFileURL(join(__dirname, "share.html")).href);
  await page.evaluate(() => document.fonts.ready);
  await page.screenshot({ path: join(__dirname, "../public/share.png") });
  // the icon of docs/brand, with its own ground filling the corners that the phone rounds itself
  const icon = readFileSync(join(__dirname, "../../docs/brand/icon.svg"), "utf8").replace('rx="96"', 'rx="0"');
  await page.setViewportSize({ width: 180, height: 180 });
  await page.setContent(`<style>body{margin:0}svg{display:block;width:180px;height:180px}</style>${icon}`);
  await page.screenshot({ path: join(__dirname, "../public/apple-touch-icon.png") });
  await browser.close();
})();
