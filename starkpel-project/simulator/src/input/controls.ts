// Keyboard and mouse mapping for the virtual hands and the simulated peripheral.
// Mouse: the active hand follows the pointer on a horizontal work plane, the wheel changes the
// plane height, the left button pinches, the right button orbits, the middle button pans and
// Shift+wheel zooms. Keys: see KEY_BINDINGS (also shown in the help dialog and the README).

import type { Handedness, PeripheralInputs, Vec3 } from '../protocol/types.ts';
import { POSE_NAMES, type PoseName } from '../hands/model.ts';
import { WORK_VOLUME, type VirtualHands } from '../hands/virtual-hands.ts';

export interface KeyBinding {
  keys: string;
  es: string;
  en: string;
}

export const KEY_BINDINGS: KeyBinding[] = [
  { keys: '1 – 5', es: 'Pose de la mano activa: abierta, pinza, puño, señalar, plana', en: 'Active hand pose: open, pinch, fist, point, flat' },
  { keys: 'M', es: 'Cambiar la mano que mueve el ratón (derecha / izquierda)', en: 'Switch the hand driven by the mouse (right / left)' },
  { keys: 'L', es: 'Mostrar u ocultar la mano izquierda', en: 'Show or hide the left hand' },
  { keys: 'Espacio / C', es: 'Embrague (mantener pulsado)', en: 'Clutch (hold)' },
  { keys: 'S', es: 'Paro (alterna)', en: 'Stop (toggle)' },
  { keys: 'A', es: 'Pedal auxiliar (mantener; pulsación larga arma la herramienta destructiva)', en: 'Auxiliary pedal (hold; a long press arms the destructive tool)' },
  { keys: 'K', es: 'Simular pérdida o recuperación del enlace del periférico', en: 'Simulate peripheral link loss or recovery' },
  { keys: 'Flechas', es: 'Mover la mano activa en el plano (Mayús: pasos de 2 cm)', en: 'Move the active hand on the plane (Shift: 2 cm steps)' },
  { keys: 'RePág / AvPág', es: 'Subir o bajar el plano de trabajo', en: 'Raise or lower the work plane' },
  { keys: '? / H', es: 'Ayuda', en: 'Help' },
  { keys: 'Ratón: mover', es: 'Mueve la mano activa sobre el plano de trabajo', en: 'Moves the active hand on the work plane' },
  { keys: 'Ratón: botón izquierdo', es: 'Pinza mientras se mantiene', en: 'Pinch while held' },
  { keys: 'Ratón: rueda', es: 'Altura del plano de trabajo (Mayús + rueda: zoom de cámara)', en: 'Work plane height (Shift + wheel: camera zoom)' },
  { keys: 'Ratón: botón derecho / central', es: 'Orbitar / desplazar la cámara', en: 'Orbit / pan the camera' },
];

export interface ControlsHost {
  pickHorizontal(clientX: number, clientY: number, height: number): Vec3 | null;
  zoom(factor: number): void;
}

export interface ControlsCallbacks {
  onPeripheralChange(p: PeripheralInputs): void;
  onHelp(): void;
  onStateChange(): void;
}

const INTERACTIVE = 'input, textarea, select, button, dialog, [contenteditable="true"]';
/** Keys that hold an input while pressed (clutch, auxiliary pedal). */
const HELD_KEYS = new Set(['Space', 'KeyC', 'KeyA']);

/** Minimal shape of the keyboard events handled here (lets the unit tests use plain objects). */
export interface KeyEventLike {
  code: string;
  key: string;
  repeat: boolean;
  shiftKey: boolean;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  target: unknown;
  preventDefault(): void;
}

function isInteractiveTarget(target: unknown): boolean {
  const t = target as { closest?: (sel: string) => unknown } | null;
  return typeof t?.closest === 'function' && t.closest(INTERACTIVE) !== null;
}

export class InputControls {
  readonly hands: VirtualHands;
  peripheral: PeripheralInputs = { connected: true, clutch_pressed: false, stop_asserted: false, aux_pressed: false };
  activeHand: Handedness = 'right';
  height = 0.2;
  /** When false (a script is playing), the manual inputs are ignored. */
  enabled = true;
  private readonly basePose: Record<Handedness, PoseName> = { left: 'open', right: 'open' };
  private pinching = false;
  private clutchKeys = new Set<string>();
  private readonly host: ControlsHost;
  private readonly surface: HTMLElement;
  private readonly cb: ControlsCallbacks;
  private readonly now: () => number;
  private readonly abort = new AbortController();

  constructor(hands: VirtualHands, host: ControlsHost, surface: HTMLElement, cb: ControlsCallbacks, now: () => number = () => performance.now()) {
    this.hands = hands;
    this.host = host;
    this.surface = surface;
    this.cb = cb;
    this.now = now;
    this.height = hands.position('right')[1];
  }

  attach(): void {
    const o = { signal: this.abort.signal };
    window.addEventListener('keydown', (e) => this.onKey(e, true), o);
    window.addEventListener('keyup', (e) => this.onKey(e, false), o);
    window.addEventListener('blur', () => this.releaseHeld(), o);
    document.addEventListener('visibilitychange', () => {
      if (document.hidden) this.releaseHeld();
    }, o);
    this.surface.addEventListener('pointermove', (e) => this.onPointerMove(e), o);
    this.surface.addEventListener('pointerdown', (e) => this.onPointerDown(e), o);
    this.surface.addEventListener('pointerup', (e) => this.onPointerUp(e), o);
    this.surface.addEventListener('pointercancel', () => this.endPinch(), o);
    this.surface.addEventListener('wheel', (e) => this.onWheel(e), { signal: this.abort.signal, passive: false });
    this.surface.addEventListener('contextmenu', (e) => e.preventDefault(), o);
  }

  detach(): void {
    this.abort.abort();
  }

  private setPeripheral(p: Partial<PeripheralInputs>): void {
    const next = { ...this.peripheral, ...p };
    if (
      next.connected === this.peripheral.connected &&
      next.clutch_pressed === this.peripheral.clutch_pressed &&
      next.stop_asserted === this.peripheral.stop_asserted &&
      next.aux_pressed === this.peripheral.aux_pressed
    ) {
      return;
    }
    this.peripheral = next;
    this.cb.onPeripheralChange({ ...next });
    this.cb.onStateChange();
  }

  /** Releases held inputs (clutch, aux, pinch): used on blur and when the page is hidden. */
  releaseHeld(): void {
    this.clutchKeys.clear();
    this.endPinch();
    this.setPeripheral({ clutch_pressed: false, aux_pressed: false });
  }

  /** Handles one keyboard event (public for the unit tests; attach() wires it to window). */
  onKey(e: KeyEventLike, down: boolean): void {
    const code = e.code;
    const interactive = isInteractiveTarget(e.target);
    // A release is always honoured, wherever the focus is and whatever modifier is held:
    // otherwise releasing Space after clicking a button (focus moved) would leave the clutch
    // pressed in every peripheral_state sent from then on.
    if (!down && HELD_KEYS.has(code)) {
      if (code === 'KeyA') this.setPeripheral({ aux_pressed: false });
      else {
        this.clutchKeys.delete(code);
        this.setPeripheral({ clutch_pressed: this.clutchKeys.size > 0 });
      }
      // On a focused button the keyup of Space activates it: do not cancel that.
      if (!interactive) e.preventDefault();
      return;
    }
    if (interactive) return;
    if (!this.enabled || e.ctrlKey || e.metaKey || e.altKey) return;
    let handled = true;
    if (code === 'Space' || code === 'KeyC') {
      if (down) this.clutchKeys.add(code);
      else this.clutchKeys.delete(code);
      this.setPeripheral({ clutch_pressed: this.clutchKeys.size > 0 });
    } else if (code === 'KeyA') {
      if (!e.repeat) this.setPeripheral({ aux_pressed: down });
    } else if (!down) {
      handled = code.startsWith('Digit') || code.startsWith('Arrow') || code.startsWith('Page') || ['KeyS', 'KeyK', 'KeyM', 'KeyL', 'KeyH', 'Slash'].includes(code);
    } else if (e.repeat && !code.startsWith('Arrow') && !code.startsWith('Page')) {
      handled = true;
    } else if (/^Digit[1-5]$/.test(code)) {
      const pose = POSE_NAMES[Number(code.slice(5)) - 1] as PoseName;
      this.basePose[this.activeHand] = pose;
      if (!this.pinching) this.hands.setPose(this.activeHand, pose, this.now());
      this.cb.onStateChange();
    } else if (code === 'KeyS') {
      this.setPeripheral({ stop_asserted: !this.peripheral.stop_asserted });
    } else if (code === 'KeyK') {
      this.setPeripheral({ connected: !this.peripheral.connected });
    } else if (code === 'KeyM') {
      this.endPinch();
      this.activeHand = this.activeHand === 'right' ? 'left' : 'right';
      if (!this.hands.isPresent(this.activeHand)) this.hands.setPresent(this.activeHand, true);
      this.height = this.hands.position(this.activeHand)[1];
      this.cb.onStateChange();
    } else if (code === 'KeyL') {
      const present = !this.hands.isPresent('left');
      this.hands.setPresent('left', present);
      if (!present && this.activeHand === 'left') this.activeHand = 'right';
      this.cb.onStateChange();
    } else if (code.startsWith('Arrow')) {
      const step = e.shiftKey ? 0.02 : 0.005;
      const d: Vec3 = code === 'ArrowLeft' ? [-step, 0, 0] : code === 'ArrowRight' ? [step, 0, 0] : code === 'ArrowUp' ? [0, 0, -step] : [0, 0, step];
      this.hands.move(this.activeHand, d);
    } else if (code === 'PageUp' || code === 'PageDown') {
      this.setHeight(this.height + (code === 'PageUp' ? 0.005 : -0.005));
    } else if (code === 'KeyH' || (code === 'Slash' && e.shiftKey) || e.key === '?') {
      this.cb.onHelp();
    } else {
      handled = false;
    }
    if (handled) e.preventDefault();
  }

  private setHeight(h: number): void {
    this.height = Math.min(WORK_VOLUME.maxY, Math.max(WORK_VOLUME.minY, h));
    const p = this.hands.position(this.activeHand);
    this.hands.setPosition(this.activeHand, [p[0], this.height, p[2]]);
  }

  private onPointerMove(e: PointerEvent): void {
    if (!this.enabled || (e.buttons & 6) !== 0) return; // orbit or pan in progress
    const hit = this.host.pickHorizontal(e.clientX, e.clientY, this.height);
    if (hit) this.hands.setPosition(this.activeHand, hit);
  }

  private onPointerDown(e: PointerEvent): void {
    this.surface.focus({ preventScroll: true });
    if (!this.enabled || e.button !== 0) return;
    this.pinching = true;
    this.hands.setPose(this.activeHand, 'pinch', this.now());
    try {
      this.surface.setPointerCapture(e.pointerId);
    } catch {
      // Synthetic events may not have an active pointer; capture is only a convenience.
    }
    this.cb.onStateChange();
  }

  private onPointerUp(e: PointerEvent): void {
    if (e.button === 0) this.endPinch();
  }

  private endPinch(): void {
    if (!this.pinching) return;
    this.pinching = false;
    this.hands.setPose(this.activeHand, this.basePose[this.activeHand], this.now());
    this.cb.onStateChange();
  }

  private onWheel(e: WheelEvent): void {
    e.preventDefault();
    // Some browsers turn Shift+wheel into horizontal scrolling (deltaX).
    const d = e.deltaY !== 0 ? e.deltaY : e.deltaX;
    if (d === 0) return;
    if (e.shiftKey) {
      this.host.zoom(d > 0 ? 1.1 : 1 / 1.1);
      return;
    }
    if (!this.enabled) return;
    this.setHeight(this.height + (d < 0 ? 0.005 : -0.005));
  }
}
