import { describe, expect, it } from 'vitest';
import { InputControls, type KeyEventLike } from '../../src/input/controls.ts';
import { poseLibraryFromVector, type HandPoseVector } from '../../src/hands/model.ts';
import { VirtualHands } from '../../src/hands/virtual-hands.ts';
import { readContractJson } from '../../tools/contracts.ts';
import type { PeripheralInputs } from '../../src/protocol/types.ts';

const lib = poseLibraryFromVector(readContractJson('vectors/hand-poses.json') as HandPoseVector);

/** A focused element: the viewport (not interactive) or a sidebar button (interactive). */
const viewport = { closest: () => null };
const button = { closest: (sel: string) => (sel.includes('button') ? {} : null) };

function key(code: string, target: unknown, extra: Partial<KeyEventLike> = {}): KeyEventLike & { prevented: boolean } {
  const e = {
    code,
    key: code,
    repeat: false,
    shiftKey: false,
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    target,
    prevented: false,
    preventDefault() {
      e.prevented = true;
    },
    ...extra,
  };
  return e;
}

function make(): { c: InputControls; sent: PeripheralInputs[] } {
  const sent: PeripheralInputs[] = [];
  const c = new InputControls(
    new VirtualHands(lib),
    { pickHorizontal: () => null, zoom: () => undefined },
    {} as HTMLElement,
    { onPeripheralChange: (p) => sent.push(p), onHelp: () => undefined, onStateChange: () => undefined },
    () => 0,
  );
  return { c, sent };
}

describe('keyboard: held inputs', () => {
  it('holds the clutch while Space is down on the viewport', () => {
    const { c, sent } = make();
    c.onKey(key('Space', viewport), true);
    expect(c.peripheral.clutch_pressed).toBe(true);
    c.onKey(key('Space', viewport), false);
    expect(c.peripheral.clutch_pressed).toBe(false);
    expect(sent.map((p) => p.clutch_pressed)).toEqual([true, false]);
  });

  it('releases the clutch when Space goes up while a button has the focus', () => {
    const { c, sent } = make();
    c.onKey(key('Space', viewport), true);
    // The user clicked a sidebar button while holding Space: the keyup targets that button.
    const up = key('Space', button);
    c.onKey(up, false);
    expect(c.peripheral.clutch_pressed).toBe(false);
    expect(sent.at(-1)?.clutch_pressed).toBe(false);
    // The keyup of Space activates the focused button, so it must not be cancelled.
    expect(up.prevented).toBe(false);
  });

  it('releases the clutch and the auxiliary pedal with a modifier held, and while a script plays', () => {
    const { c } = make();
    c.onKey(key('KeyC', viewport), true);
    c.onKey(key('KeyA', viewport), true);
    expect(c.peripheral.clutch_pressed && c.peripheral.aux_pressed).toBe(true);
    c.enabled = false;
    c.onKey(key('KeyC', viewport, { ctrlKey: true }), false);
    c.onKey(key('KeyA', viewport, { altKey: true }), false);
    expect(c.peripheral.clutch_pressed).toBe(false);
    expect(c.peripheral.aux_pressed).toBe(false);
  });

  it('keeps the clutch while the other clutch key is still held', () => {
    const { c } = make();
    c.onKey(key('Space', viewport), true);
    c.onKey(key('KeyC', viewport), true);
    c.onKey(key('Space', button), false);
    expect(c.peripheral.clutch_pressed).toBe(true);
    c.onKey(key('KeyC', viewport), false);
    expect(c.peripheral.clutch_pressed).toBe(false);
  });

  it('does not press anything from a focused button', () => {
    const { c, sent } = make();
    c.onKey(key('Space', button), true);
    c.onKey(key('KeyS', button), true);
    expect(sent).toEqual([]);
    expect(c.peripheral.stop_asserted).toBe(false);
  });
});
