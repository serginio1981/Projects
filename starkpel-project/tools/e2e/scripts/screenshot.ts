// Web simulator against a live runtime, captured with Playwright (research prototype, not a
// medical device). Used by tools/e2e/run_demo.py; it reuses simulator/node_modules (Playwright
// 1.63.0, browsers already installed) and the PNG decoder of the simulator's browser tests.
//
//   node tools/e2e/scripts/screenshot.ts <viewer url> <output png>
//
// Prints one JSON line with what it checked; exit code 1 when a check fails.
import { pathToFileURL } from 'node:url';
import { dirname, join, resolve } from 'node:path';
import { writeFileSync } from 'node:fs';

const root = resolve(dirname(new URL(import.meta.url).pathname), '..', '..', '..');
const simulator = join(root, 'simulator');
const { chromium } = await import(pathToFileURL(join(simulator, 'node_modules', 'playwright', 'index.mjs')).href);
const { decodePng, imageStats } = await import(pathToFileURL(join(simulator, 'test', 'e2e', 'png.ts')).href);

const [url, out] = process.argv.slice(2);
if (!url || !out) {
  console.error('usage: screenshot.ts <viewer url> <output png>');
  process.exit(2);
}
const args = ['--use-gl=angle', '--use-angle=swiftshader', '--enable-unsafe-swiftshader', '--ignore-gpu-blocklist'];
const executablePath = process.env.STARKPEL_CHROMIUM_PATH;
const browser = await chromium.launch({ args, ...(executablePath ? { executablePath } : {}) });
const result: Record<string, unknown> = { url };
let failed = false;
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  const consoleErrors: string[] = [];
  page.on('console', (m: { type(): string; text(): string }) => {
    if (m.type() === 'error') consoleErrors.push(m.text());
  });
  await page.goto(url);
  await page.locator('#conn-status', { hasText: 'Conectado' }).waitFor({ timeout: 30_000 });
  result.connected = true;
  await page.locator('#synthetic-badge', { hasText: 'Fantoma sintético' }).waitFor({ state: 'visible', timeout: 30_000 });
  result.prototype_label = await page.locator('#prototype-label').textContent();
  result.prototype_label_visible = await page.locator('#prototype-label').isVisible();
  result.synthetic_badge_visible = true;
  // The identity dialog opens while no session is active; close it ("later") to show the model.
  const dialog = page.locator('#identity-dialog[open]');
  if (await dialog.count()) {
    await page.click('#identity-later');
    await dialog.waitFor({ state: 'detached', timeout: 5_000 }).catch(() => undefined);
  }
  await page.waitForTimeout(2_000); // a few rendered frames with the case model
  const png = await page.screenshot();
  writeFileSync(out, png);
  const box = await page.locator('#viewport canvas.gl').boundingBox();
  const img = decodePng(new Uint8Array(png));
  const rect = box ? { x: Math.round(box.x), y: Math.round(box.y), width: Math.round(box.width), height: Math.round(box.height) } : undefined;
  const stats = imageStats(img, rect);
  result.canvas_colors = stats.colors;
  result.canvas_luma_std = Number(stats.lumaStd.toFixed(2));
  result.console_errors = consoleErrors.slice(0, 5);
  failed = !(result.prototype_label_visible && stats.colors > 50 && stats.lumaStd > 2);
} catch (err) {
  result.error = String(err);
  failed = true;
} finally {
  await browser.close();
}
console.log(JSON.stringify({ ...result, ok: !failed }));
process.exit(failed ? 1 : 0);
