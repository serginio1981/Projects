// End-to-end tests: the built viewer (dist/, produced by `pnpm e2e` before running) served by the
// in-process mock runtime, driven by Playwright's Chromium with software WebGL (SwiftShader).
// Every test restarts the mock (fresh scene) and opens a fresh page, so tests do not depend on
// each other. Screenshots go to test-results/ (not versioned).

import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { chromium, type Browser, type BrowserContext, type Page } from 'playwright';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { MockRuntime } from '../../tools/mock-runtime/server.ts';
import { changedFraction, decodePng, imageStats, rectDifference, type Rgba } from './png.ts';

const ROOT = resolve(import.meta.dirname, '..', '..');
const DIST = join(ROOT, 'dist');
const OUT = join(ROOT, 'test-results');
const CHROMIUM_ARGS = ['--use-gl=angle', '--use-angle=swiftshader', '--enable-unsafe-swiftshader', '--ignore-gpu-blocklist'];

type Json = Record<string, any>;

let browser: Browser;
let mock: MockRuntime;
let context: BrowserContext;
let page: Page;
let consoleErrors: string[];
/** Console errors expected while the test deliberately stops the runtime (see README). */
let outageErrors: string[];
let inOutage = false;

async function waitUntil(cond: () => boolean | Promise<boolean>, timeoutMs: number, what: string): Promise<void> {
  const t0 = Date.now();
  while (!(await cond())) {
    if (Date.now() - t0 > timeoutMs) throw new Error(`timeout: ${what}`);
    await new Promise((r) => setTimeout(r, 50));
  }
}

async function shot(name: string): Promise<void> {
  await page.screenshot({ path: join(OUT, `${name}.png`) });
}

async function snapshot(): Promise<Json> {
  return page.evaluate(() => (window as unknown as { __starkpelDebug: { snapshot(): Json } }).__starkpelDebug.snapshot());
}

type Rect = { x: number; y: number; width: number; height: number };

/** Pixels of a WebGL canvas (preserveDrawingBuffer), unaffected by dialogs on top of it. */
async function canvasImage(selector: string): Promise<Rgba> {
  const dataUrl = await page.evaluate((sel) => (document.querySelector(sel) as HTMLCanvasElement).toDataURL('image/png'), selector);
  return decodePng(new Uint8Array(Buffer.from(dataUrl.split(',')[1] as string, 'base64')));
}

/** Screen rectangle of the case surfaces in canvas pixels (the debug hook gives CSS pixels). */
async function modelRect(img: Rgba): Promise<Rect> {
  const r = await page.evaluate(() => {
    const dbg = (window as unknown as { __starkpelDebug: { surfaceScreenRect(): Rect | null } }).__starkpelDebug;
    const c = document.querySelector('#viewport canvas.gl') as HTMLCanvasElement;
    return { rect: dbg.surfaceScreenRect(), cw: c.clientWidth };
  });
  if (!r.rect) throw new Error('no surfaces on screen');
  const k = img.width / r.cw;
  const x = Math.floor(r.rect.x * k);
  const y = Math.floor(r.rect.y * k);
  return { x, y, width: Math.min(img.width - x, Math.ceil(r.rect.width * k)), height: Math.min(img.height - y, Math.ceil(r.rect.height * k)) };
}

async function setModelVisible(v: boolean): Promise<void> {
  await page.evaluate((vis) => (window as unknown as { __starkpelDebug: { setModelVisible(x: boolean): void } }).__starkpelDebug.setModelVisible(vis), v);
  await page.waitForTimeout(300); // a few rendered frames
}

async function hudValue(label: string): Promise<string> {
  return page.evaluate((l) => {
    const dts = [...document.querySelectorAll('#hud dt')];
    const dt = dts.find((d) => d.textContent === l);
    return dt?.nextElementSibling?.textContent ?? '';
  }, label);
}

async function dismissIdentity(): Promise<void> {
  await page.locator('#identity-dialog[open]').waitFor({ timeout: 15_000 });
  await page.click('#identity-later');
  await page.locator('#identity-dialog[open]').waitFor({ state: 'detached', timeout: 5_000 }).catch(() => undefined);
  await waitUntil(() => page.evaluate(() => !(document.getElementById('identity-dialog') as HTMLDialogElement).open), 5_000, 'dialog closed');
}

beforeAll(async () => {
  if (!existsSync(join(DIST, 'index.html'))) throw new Error('dist/ is missing: run `pnpm e2e` (it builds first) or `pnpm build`');
  mkdirSync(OUT, { recursive: true });
  // A long peripheral timeout keeps software-rendering stalls of the page from tripping the
  // runtime fail-safe during the tests; the fail-safe itself is covered by unit tests.
  mock = new MockRuntime({ port: 0, staticDir: DIST, peripheralTimeoutMs: 1000 });
  await mock.start();
  const executablePath = process.env.STARKPEL_CHROMIUM_PATH;
  browser = await chromium.launch({ args: CHROMIUM_ARGS, ...(executablePath ? { executablePath } : {}) });
});

afterAll(async () => {
  await browser?.close();
  await mock?.stop();
});

beforeEach(async () => {
  await mock.stop();
  await mock.start();
  mock.received.length = 0;
  consoleErrors = [];
  outageErrors = [];
  inOutage = false;
  context = await browser.newContext({ viewport: { width: 1400, height: 900 } });
  page = await context.newPage();
  page.on('console', (m) => {
    if (m.type() === 'error') (inOutage ? outageErrors : consoleErrors).push(m.text());
  });
  page.on('pageerror', (e) => consoleErrors.push(`pageerror: ${e.message}`));
  await page.goto(`${mock.url}/`);
  await page.locator('#conn-status', { hasText: 'Conectado' }).waitFor({ timeout: 20_000 });
});

afterEach(async () => {
  await context?.close();
  await waitUntil(() => !mock.hasController, 5_000, 'controller seat released');
  // Zero console errors outside the deliberate outage window.
  expect(consoleErrors).toEqual([]);
});

describe('viewer against the mock runtime', () => {
  it('connects, shows the runtime state, the prototype label and the case identity screen', async () => {
    await expect(page.locator('#prototype-label').textContent()).resolves.toBe('Prototipo de investigación — no usar para decisiones clínicas');
    expect(await page.locator('#prototype-label').isVisible()).toBe(true);
    expect(await page.locator('#tool-indicator').isVisible()).toBe(true);
    await page.locator('#synthetic-badge', { hasText: 'Fantoma sintético' }).waitFor({ state: 'visible' });
    await page.locator('#hud', { hasText: 'Supervisor' }).waitFor();
    await waitUntil(async () => (await snapshot()).tick !== null && (await snapshot()).caseLoaded === true, 15_000, 'scene state and case');

    // Identity confirmation before the session: title, version and hash of the case.
    await page.locator('#identity-dialog[open]').waitFor({ timeout: 15_000 });
    const text = await page.locator('#identity-fields').innerText();
    expect(text).toContain(mock.bundle.title);
    expect(text).toContain(String(mock.bundle.caseVersion));
    expect(text).toContain(mock.bundle.manifestSha256);
    await shot('e2e-identity');
    await page.click('#identity-confirm');
    await waitUntil(() => mock.validReceived('command').some((m) => (m.data as Json).name === 'confirm_case_identity'), 5_000, 'confirm command');
    await page.locator('#identity-state', { hasText: 'Identidad confirmada' }).waitFor({ timeout: 5_000 });
    await shot('e2e-connected');
  });

  it('draws a non-blank 3D view', async () => {
    await dismissIdentity();
    await waitUntil(async () => (await snapshot()).caseLoaded === true, 15_000, 'case loaded');
    await page.waitForTimeout(500);
    const png = await page.locator('#viewport canvas.gl').screenshot();
    writeFileSync(join(OUT, 'e2e-canvas.png'), png);
    const img = decodePng(new Uint8Array(png));
    const st = imageStats(img);
    expect(st.colors).toBeGreaterThan(50);
    expect(st.lumaStd).toBeGreaterThan(5);
    // The table and grid alone would pass the checks above: the case model itself must be
    // drawn. Its screen rectangle changes substantially when the model is hidden.
    expect((await snapshot()).surfaces).toBe((JSON.parse(new TextDecoder().decode(mock.bundle.manifestBytes)) as Json).anatomy.surfaces.length);
    const withModel = await canvasImage('#viewport canvas.gl');
    const rect = await modelRect(withModel);
    expect(rect.width * rect.height).toBeGreaterThan(400);
    await setModelVisible(false);
    const withoutModel = await canvasImage('#viewport canvas.gl');
    await setModelVisible(true);
    expect(changedFraction(withModel, withoutModel, rect)).toBeGreaterThan(0.2);
  });

  it('mouse moves with the clutch held send valid hand_frame and peripheral_state messages', async () => {
    await dismissIdentity();
    const box = await page.locator('#viewport').boundingBox();
    if (!box) throw new Error('no viewport box');
    await page.focus('#viewport');
    const before = mock.received.length;
    await page.keyboard.down('Space');
    for (let i = 0; i <= 10; i++) {
      await page.mouse.move(box.x + box.width * (0.3 + 0.04 * i), box.y + box.height * (0.5 + 0.01 * i));
      await page.waitForTimeout(40);
    }
    await page.waitForTimeout(200);
    await page.keyboard.up('Space');
    await page.waitForTimeout(200);
    await shot('e2e-hands');
    const recent = mock.received.slice(before);
    // Everything the viewer sent passed strict JSON parsing and ws-client-message validation.
    expect(recent.filter((r) => r.error !== null)).toEqual([]);
    const periph = recent.filter((r) => (r.msg as Json).type === 'peripheral_state').map((r) => (r.msg as Json).data);
    expect(periph.some((p) => p.clutch_pressed === true && p.connected === true)).toBe(true);
    expect(periph.at(-1)?.clutch_pressed).toBe(false);
    const frames = recent.filter((r) => (r.msg as Json).type === 'hand_frame').map((r) => (r.msg as Json).data);
    expect(frames.length).toBeGreaterThan(10);
    const ids = frames.map((f) => f.frame_id as number);
    for (let i = 1; i < ids.length; i++) expect(ids[i]).toBeGreaterThan(ids[i - 1] as number);
    const wrists = frames.map((f) => (f.hands as Json[]).find((h) => h.handedness === 'right')?.joints[0] as number[]);
    const xs = wrists.map((w) => w[0] as number);
    expect(Math.max(...xs) - Math.min(...xs)).toBeGreaterThan(0.02);
    for (const f of frames) expect((f.hands as Json[])[0]?.joints.length).toBe(26);
    // The runtime echoed the hands and saw the clutch.
    await waitUntil(() => mock.scene?.peripheral.connected === true, 2_000, 'peripheral connected in the mock');
  });

  it('a command from the palette reaches the runtime and the state reflects it', async () => {
    await dismissIdentity();
    await page.click('#tool-buttons button[data-tool="measure"]');
    await waitUntil(() => mock.validReceived('command').some((m) => JSON.stringify(m.data) === '{"name":"set_tool","params":{"tool":"measure"}}'), 5_000, 'set_tool command');
    // The mock rejects set_tool without a session (no_session): the viewer shows the result.
    await page.locator('#last-result', { hasText: 'set_tool' }).waitFor({ timeout: 5_000 });
    await page.click('#snapshot-buttons button >> nth=0');
    await waitUntil(() => mock.validReceived('command').some((m) => (m.data as Json).name === 'snapshot'), 5_000, 'snapshot command');
  });

  it('the multiview preview draws one distinct tile per view', async () => {
    await dismissIdentity();
    await waitUntil(async () => (await snapshot()).caseLoaded === true, 15_000, 'case loaded');
    await page.check('#quilt-enable');
    await page.locator('#quilt-box').waitFor({ state: 'visible' });
    await page.waitForTimeout(800);
    await page.locator('#quilt-box').scrollIntoViewIfNeeded();
    await shot('e2e-quilt');
    const snap = await snapshot();
    const rects = snap.quiltRects as { x: number; y: number; width: number; height: number }[];
    const n = mock.opts.viewSet.views.length;
    expect(rects.length).toBe(n);
    const dataUrl = await page.evaluate(() => (document.getElementById('quilt-canvas') as HTMLCanvasElement).toDataURL('image/png'));
    const img = decodePng(new Uint8Array(Buffer.from(dataUrl.split(',')[1] as string, 'base64')));
    expect([img.width, img.height]).toEqual(snap.quiltSize);
    for (const r of rects) expect(imageStats(img, r).lumaStd).toBeGreaterThan(3);
    for (let i = 0; i < n; i++) {
      for (let j = i + 1; j < n; j++) {
        const a = rects[i] as { x: number; y: number; width: number; height: number };
        const b = rects[j] as { x: number; y: number };
        expect(rectDifference(img, a, b), `tiles ${i} and ${j}`).toBeGreaterThan(0.5);
      }
    }
    // Every tile draws the case model, not only the table: hiding the model changes each one.
    await setModelVisible(false);
    const bare = await canvasImage('#quilt-canvas');
    await setModelVisible(true);
    for (const [i, r] of rects.entries()) expect(changedFraction(img, bare, r), `tile ${i}`).toBeGreaterThan(0.01);
  });

  it('permanent tool and arming indicator, arming from the console, runtime peripheral state, identity again after the session', async () => {
    const indicator = page.locator('#tool-indicator');
    expect(await indicator.isVisible()).toBe(true);
    await page.locator('#identity-dialog[open]').waitFor({ timeout: 15_000 });
    await page.click('#identity-confirm');
    await indicator.filter({ hasText: 'Herramienta: navegar' }).waitFor({ timeout: 5_000 });
    await page.locator('#operator-select option').first().waitFor({ state: 'attached', timeout: 5_000 });
    await page.selectOption('#operator-select', 'operator-1');
    await page.click('#operator-set');
    await waitUntil(() => mock.scene?.operator === 'operator-1', 5_000, 'operator set');
    await page.click('#session-start');
    await waitUntil(() => mock.scene?.sessionState === 'active', 5_000, 'session active');
    await page.click('#mode-rehearsal');
    await waitUntil(() => mock.scene?.mode === 'rehearsal', 5_000, 'rehearsal mode');
    await page.click('#tool-buttons button[data-tool="resect"]');
    await indicator.filter({ hasText: 'Herramienta: resecar — desarmada' }).waitFor({ timeout: 5_000 });
    expect(await indicator.getAttribute('class')).toContain('destructive');
    await page.click('#arm-tool');
    await indicator.filter({ hasText: 'Herramienta: resecar — ARMADA' }).waitFor({ timeout: 5_000 });
    expect(await indicator.getAttribute('class')).toContain('armed');
    expect(mock.scene?.toolArmed).toBe(true);
    // The indicator stays in the top bar, inside the window, whatever the sidebar scroll.
    const box = await indicator.boundingBox();
    expect(box !== null && box.y >= 0 && box.y + box.height <= 900).toBe(true);
    expect((await snapshot()).simVisible).toBe(true);
    await shot('e2e-armed');
    await page.click('#disarm-tool');
    await indicator.filter({ hasText: 'Herramienta: resecar — desarmada' }).waitFor({ timeout: 5_000 });

    // The HUD shows the peripheral the runtime reports: the runtime stops hearing this page
    // (its peripheral_state is ignored), times out and declares the peripheral lost, while the
    // page itself still sends "connected, stop released".
    expect(await hudValue('Periférico')).toBe('conectado');
    const scene = mock.scene as unknown as { applyPeripheral: unknown };
    scene.applyPeripheral = () => undefined;
    try {
      await waitUntil(async () => (await hudValue('Periférico')) === 'perdido', 5_000, 'HUD shows the runtime peripheral lost');
      expect(await hudValue('Paro')).toBe('activo');
      expect(await hudValue('Entradas enviadas por esta página')).toContain('Periférico conectado');
      expect(await hudValue('Entradas enviadas por esta página')).toContain('Paro inactivo');
    } finally {
      delete (scene as { applyPeripheral?: unknown }).applyPeripheral;
    }
    await waitUntil(async () => (await hudValue('Periférico')) === 'conectado', 5_000, 'peripheral back');

    // end_session clears the identity confirmation: the screen is presented again.
    await page.click('#session-end');
    await waitUntil(() => mock.scene?.sessionState !== 'active', 5_000, 'session ended');
    await page.locator('#identity-dialog[open]').waitFor({ timeout: 5_000 });
  });

  it('applies a clip plane that is already active when the case finishes loading', async () => {
    await dismissIdentity();
    // Clip plane (case frame) hiding x < 0, set before this page connects: the first
    // scene_state carries it while the case is still downloading.
    (mock.scene as unknown as { clip: unknown }).clip = { point: [0, 0, 0], normal: [1, 0, 0] };
    await page.reload();
    await page.locator('#conn-status', { hasText: 'Conectado' }).waitFor({ timeout: 20_000 });
    await dismissIdentity();
    await waitUntil(async () => (await snapshot()).caseLoaded === true, 15_000, 'case loaded');
    await page.waitForTimeout(300);
    const clip = (await snapshot()).clip as { active: boolean; clipped: number; total: number };
    expect(clip.active).toBe(true);
    expect(clip.clipped).toBe(clip.total);
    expect(clip.total).toBeGreaterThan(1);
    const clipped = await canvasImage('#viewport canvas.gl');
    const rect = await modelRect(clipped);
    (mock.scene as unknown as { clip: unknown }).clip = null;
    await waitUntil(async () => ((await snapshot()).clip as { active: boolean }).active === false, 5_000, 'clip removed');
    await page.waitForTimeout(300);
    const whole = await canvasImage('#viewport canvas.gl');
    // Half of the model was hidden: the drawing really changes.
    expect(changedFraction(clipped, whole, rect)).toBeGreaterThan(0.1);
  });

  it('removes the drawn case when the runtime announces a different case that fails to load', async () => {
    await dismissIdentity();
    await waitUntil(async () => (await snapshot()).caseLoaded === true && (await snapshot()).surfaces > 0, 15_000, 'case drawn');
    const bundle = mock.bundle as unknown as { manifestSha256: string };
    const realSha = bundle.manifestSha256;
    inOutage = true;
    try {
      await mock.stop();
      // The new hello announces another manifest hash; the bytes served do not match it.
      bundle.manifestSha256 = 'f'.repeat(64);
      await mock.start();
      await waitUntil(async () => String((await snapshot()).caseMessage).includes('manifest_hash_mismatch'), 20_000, 'case load error shown');
    } finally {
      bundle.manifestSha256 = realSha;
    }
    inOutage = false;
    const snap = await snapshot();
    expect(snap.caseLoaded).toBe(false);
    // Nothing of the previous case stays on screen under the new identity.
    expect(snap.surfaces).toBe(0);
    for (const e of outageErrors) expect(e).toMatch(/WebSocket connection to 'ws:\/\/127\.0\.0\.1:\d+\/ws\/v1' failed/);
  });

  it('plays an example input script: open_session, commands, peripheral events and hand frames', async () => {
    await dismissIdentity();
    await page.selectOption('#script-select', { label: 'arm-with-aux-long-press-then-stop.json' });
    const before = mock.received.length;
    await page.click('#script-play');
    await page.locator('#script-status', { hasText: 'Guion terminado' }).waitFor({ timeout: 20_000 });
    await shot('e2e-script');
    const recent = mock.received.slice(before);
    expect(recent.filter((r) => r.error !== null)).toEqual([]);
    const names = recent.filter((r) => (r.msg as Json).type === 'command').map((r) => (r.msg as Json).data.name as string);
    expect(names.slice(0, 3)).toEqual(['confirm_case_identity', 'set_operator', 'start_session']);
    const periph = recent.filter((r) => (r.msg as Json).type === 'peripheral_state').map((r) => (r.msg as Json).data);
    expect(periph.some((p) => p.aux_pressed === true)).toBe(true);
    expect(periph.some((p) => p.connected === false && p.stop_asserted === true)).toBe(true);
    expect(recent.filter((r) => (r.msg as Json).type === 'hand_frame').length).toBeGreaterThan(10);
    expect(mock.scene?.sessionState).toBe('active');
  });

  it('drops a malformed scene_state, counts it and keeps drawing the next valid ones', async () => {
    await dismissIdentity();
    await waitUntil(async () => (await snapshot()).tick !== null, 10_000, 'scene state');
    const scene = mock.scene as unknown as { sceneState: (now: number) => Record<string, unknown> };
    const original = scene.sceneState.bind(scene);
    // For half a second the runtime sends scene_state without `sim` (not schema-valid).
    scene.sceneState = (now: number) => {
      const d = original(now);
      delete d['sim'];
      return d;
    };
    try {
      await waitUntil(async () => (await snapshot()).clientErrors > 0, 5_000, 'malformed scene_state counted');
      // The malformed states are not applied: the viewer keeps the last valid one.
      const frozen = (await snapshot()).tick;
      await page.waitForTimeout(500);
      expect((await snapshot()).tick).toBe(frozen);
    } finally {
      delete (scene as { sceneState?: unknown }).sceneState;
    }
    const before = (await snapshot()).tick as number;
    await waitUntil(async () => ((await snapshot()).tick as number) > before, 5_000, 'valid scene_state drawn again');
    expect(await hudValue('Mensajes o cuadros no procesados')).not.toBe('');
  });

  it('shows the disconnection and recovers when the runtime comes back', async () => {
    await dismissIdentity();
    inOutage = true;
    await mock.stop();
    await page.locator('#disconnect-banner:not([hidden])', { hasText: 'Desconectado' }).waitFor({ timeout: 15_000 });
    await shot('e2e-disconnected');
    await page.waitForTimeout(1500);
    await mock.start();
    await page.locator('#conn-status', { hasText: 'Conectado' }).waitFor({ timeout: 20_000 });
    await page.locator('#disconnect-banner').waitFor({ state: 'hidden', timeout: 5_000 });
    inOutage = false;
    await waitUntil(async () => (await snapshot()).tick !== null, 10_000, 'scene state after recovery');
    await shot('e2e-recovered');
    // Browser-generated "WebSocket connection ... failed" messages while the runtime is down are
    // the only errors tolerated, and only inside the outage window.
    writeFileSync(join(OUT, 'e2e-outage-console.txt'), `${outageErrors.join('\n')}\n`);
    for (const e of outageErrors) expect(e).toMatch(/WebSocket connection to 'ws:\/\/127\.0\.0\.1:\d+\/ws\/v1' failed/);
  });
});
