// Pure helpers for the safety-relevant parts of the HUD, kept apart from the DOM so they are
// unit-tested. The runtime is the only source of truth: the peripheral rows show the effective
// inputs the runtime reports in scene_state.peripheral (after its fail-safe rules and timeout),
// never the local keyboard state; what this page sends is shown on a separate row.

import { isDestructiveTool, type PeripheralInputs, type SceneStateData } from '../protocol/types.ts';
import { t, type MessageKey } from './i18n.ts';

export type HudRow = [MessageKey, string, string?];

function onOff(b: boolean): string {
  return b ? t('hud.on') : t('hud.off');
}

/**
 * Peripheral rows. `scene` is the newest scene_state (null without a connection); `sent` is the
 * peripheral state this page sends, or null when it sends none (observer, or a runtime that
 * does not accept peripheral_state).
 */
export function peripheralRows(scene: SceneStateData | null, sent: PeripheralInputs | null): HudRow[] {
  const rows: HudRow[] = [];
  const p = scene?.peripheral ?? null;
  rows.push(['hud.link', p ? (p.connected ? t('hud.connected') : t('hud.lost')) : '—', p && !p.connected ? 'bad' : undefined]);
  rows.push(['hud.clutch', p ? onOff(p.clutch_pressed) : '—', p?.clutch_pressed ? 'good' : undefined]);
  rows.push(['hud.stop', p ? onOff(p.stop_asserted) : '—', p?.stop_asserted ? 'bad' : undefined]);
  rows.push(['hud.aux', p ? onOff(p.aux_pressed) : '—']);
  const sentText = sent
    ? `${t('hud.link')} ${sent.connected ? t('hud.connected') : t('hud.lost')} · ${t('hud.clutch')} ${onOff(sent.clutch_pressed)} · ${t('hud.stop')} ${onOff(sent.stop_asserted)} · ${t('hud.aux')} ${onOff(sent.aux_pressed)}`
    : t('hud.not_sent');
  rows.push(['hud.sent_inputs', sentText, 'muted']);
  return rows;
}

export interface ToolIndicator {
  text: string;
  armed: boolean;
  destructive: boolean;
}

/**
 * Permanent tool and arming indicator of the top bar (brief section 9.3). Always present:
 * without a scene_state the tool is unknown and the indicator says so.
 */
export function toolIndicator(scene: SceneStateData | null): ToolIndicator {
  if (!scene) return { text: `${t('hud.tool')}: — (${t('hud.unknown')})`, armed: false, destructive: false };
  const name = t(`tool.${scene.tool}` as MessageKey);
  if (!isDestructiveTool(scene.tool)) return { text: `${t('hud.tool')}: ${name}`, armed: false, destructive: false };
  const armed = scene.tool_armed;
  return { text: `${t('hud.tool')}: ${name} — ${armed ? t('hud.armed') : t('hud.disarmed')}`, armed, destructive: true };
}
