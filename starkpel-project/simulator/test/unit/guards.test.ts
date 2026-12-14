import { readdirSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { helloProblem, latencyReportProblem, sceneStateProblem } from '../../src/protocol/guards.ts';
import { CONTRACTS_DIR, readContractJson } from '../../tools/contracts.ts';

type Msg = { type: string; data: Record<string, unknown> };
const DIR = 'examples/valid/ws-server-message';
const examples: Msg[] = readdirSync(join(CONTRACTS_DIR, DIR))
  .filter((f) => f.endsWith('.json'))
  .map((f) => readContractJson(`${DIR}/${f}`) as Msg);
const byType = (t: string): Msg[] => examples.filter((m) => m.type === t);
const clone = <T>(v: T): T => JSON.parse(JSON.stringify(v)) as T;

describe('structural checks of server messages', () => {
  it('accept every valid contract example', () => {
    expect(byType('scene_state').length).toBeGreaterThanOrEqual(3);
    for (const m of byType('scene_state')) expect(sceneStateProblem(m.data)).toBeNull();
    expect(byType('hello').length).toBeGreaterThanOrEqual(2);
    for (const m of byType('hello')) expect(helloProblem(m.data)).toBeNull();
    for (const m of byType('latency_report')) expect(latencyReportProblem(m.data)).toBeNull();
  });

  it('reject a scene_state missing or breaking a field the viewer dereferences', () => {
    const base = byType('scene_state')[0]!.data;
    const cases: [string, (d: any) => void][] = [
      ['scene_state.peripheral', (d) => delete d.peripheral],
      ['scene_state.sim', (d) => (d.sim.particle_count = -1)],
      ['scene_state.hands', (d) => (d.hands = [{ handedness: 'right', confidence: 1, joints: [[0, 0, 0]] }])],
      ['scene_state.model_transform', (d) => (d.model_transform.scale = 0)],
      ['scene_state.tool', (d) => (d.tool = 'scalpel')],
      ['scene_state.playback', (d) => (d.playback.phase = Number.NaN)],
      ['scene_state.clip_plane', (d) => (d.clip_plane = { point: [0, 0], normal: [0, 0, 1] })],
    ];
    for (const [field, mutate] of cases) {
      const d = clone(base);
      mutate(d);
      expect(sceneStateProblem(d), field).toBe(field);
    }
    expect(sceneStateProblem(null)).not.toBeNull();
  });

  it('reject a hello whose view set or case cannot be used', () => {
    const base = byType('hello').find((m) => m.data['case'] !== null)!.data;
    const d1 = clone(base) as any;
    d1.display.view_set.views[0].view = [1, 2, 3];
    expect(helloProblem(d1)).toBe('hello.display.view_set.views');
    const d2 = clone(base) as any;
    d2.case.manifest_sha256 = 'not-a-hash';
    expect(helloProblem(d2)).toBe('hello.case');
    const d3 = clone(base) as any;
    delete d3.inputs;
    expect(helloProblem(d3)).toBe('hello.inputs');
    const d4 = clone(base) as any;
    d4.display.view_set.quilt.view_rects.pop();
    expect(helloProblem(d4)).toBe('hello.display.view_set.quilt');
    expect(latencyReportProblem({ stages: 'none' })).toBe('latency_report.stages');
  });
});
