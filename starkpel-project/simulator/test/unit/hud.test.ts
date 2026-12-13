import { describe, expect, it } from 'vitest';
import { peripheralRows, toolIndicator } from '../../src/ui/hud.ts';
import { setLang } from '../../src/ui/i18n.ts';
import { readContractJson } from '../../tools/contracts.ts';
import type { SceneStateData } from '../../src/protocol/types.ts';

const stopped = (readContractJson('examples/valid/ws-server-message/scene-state-stopped.json') as { data: SceneStateData }).data;
const armed = (readContractJson('examples/valid/ws-server-message/scene-state-rehearsal-armed.json') as { data: SceneStateData }).data;
const ready = (readContractJson('examples/valid/ws-server-message/scene-state-ready-no-session.json') as { data: SceneStateData }).data;

const value = (rows: ReturnType<typeof peripheralRows>, key: string): string | undefined => rows.find((r) => r[0] === key)?.[1];

describe('HUD peripheral rows', () => {
  it('show the effective peripheral of scene_state, not what this page sends', () => {
    setLang('es');
    // The runtime declared the peripheral lost (timeout) while this page still sends "connected".
    const lost: SceneStateData = { ...ready, peripheral: { connected: false, clutch_pressed: false, stop_asserted: true, aux_pressed: false } };
    const sent = { connected: true, clutch_pressed: true, stop_asserted: false, aux_pressed: false };
    const rows = peripheralRows(lost, sent);
    expect(value(rows, 'hud.link')).toBe('perdido');
    expect(value(rows, 'hud.stop')).toBe('activo');
    expect(value(rows, 'hud.clutch')).toBe('inactivo');
    expect(rows.find((r) => r[0] === 'hud.stop')?.[2]).toBe('bad');
    // The local state is still visible, on its own row.
    expect(value(rows, 'hud.sent_inputs')).toContain('Embrague activo');
  });

  it('follows the stop of the contract example and says when nothing is sent', () => {
    setLang('es');
    const rows = peripheralRows(stopped, null);
    expect(value(rows, 'hud.stop')).toBe(stopped.peripheral.stop_asserted ? 'activo' : 'inactivo');
    expect(value(rows, 'hud.sent_inputs')).toBe('esta página no envía periférico');
  });

  it('shows no value without a scene_state (no connection)', () => {
    const rows = peripheralRows(null, null);
    for (const k of ['hud.link', 'hud.clutch', 'hud.stop', 'hud.aux']) expect(value(rows, k)).toBe('—');
  });
});

describe('permanent tool indicator', () => {
  it('names the tool and its arming state', () => {
    setLang('es');
    expect(armed.tool_armed).toBe(true);
    const a = toolIndicator(armed);
    expect(a).toEqual({ text: `Herramienta: ${armed.tool === 'resect' ? 'resecar' : 'incidir'} — ARMADA`, armed: true, destructive: true });
    const disarmed = toolIndicator({ ...armed, tool_armed: false });
    expect(disarmed.armed).toBe(false);
    expect(disarmed.destructive).toBe(true);
    expect(disarmed.text).toMatch(/— desarmada$/);
    expect(toolIndicator({ ...ready, tool: 'measure', tool_armed: false })).toEqual({ text: 'Herramienta: medir', armed: false, destructive: false });
  });

  it('is present, with an explicit unknown state, without a scene_state; and translated', () => {
    setLang('es');
    expect(toolIndicator(null).text).toBe('Herramienta: — (sin estado del runtime)');
    setLang('en');
    expect(toolIndicator(armed).text).toMatch(/^Tool: (resect|incise) — ARMED$/);
    setLang('es');
  });
});
