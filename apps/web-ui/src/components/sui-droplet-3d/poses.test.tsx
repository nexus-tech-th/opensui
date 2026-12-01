/** Every live state must read apart at a glance, stay inside its avatar slot, and keep two eyes. */
import { act, render } from '@testing-library/react';
import { createRoot, extend, type Catalogue } from '@react-three/fiber';
import * as THREE from 'three';
import { describe, expect, it, vi } from 'vitest';
import { defaultDroplet } from '../../lib/demo-data';
import { AGENT_STATUSES, DROPLET_SHAPES, RESTING_EXPRESSIONS, type AgentStatus, type DropletShape, type SuiDropletConfig } from '../../types/protocol';
import { CssDroplet } from './CssDroplet';
import { DropletScene } from './DropletScene';
import { compactEyeStyle, eyeExpression, eyeStyle, EYE_STYLES } from './eyes';
import { frontSurfaceZ, getBubbleTexture, getEyePlacement, getSoftGlowTexture } from './geometry';
import { POSE_COLORS, POSE_PROPS, orbitFor } from './poses';
import { setOpacity } from './props';
import { createPosture, posture } from './posture';
import { createDropletRecord } from './viewRegistry';

vi.mock('./environment', () => ({ getStudioEnvironment: () => null, subscribeStudioEnvironment: () => () => {} }));
vi.mock('@react-three/fiber', async () => await vi.importActual('@react-three/fiber/dist/react-three-fiber.esm.js'));

extend(THREE as unknown as Catalogue);

describe('the fifteen poses', () => {
  it('fades a sleeping letter mesh itself and its grouped pieces', () => {
    const ownMaterial = new THREE.MeshBasicMaterial({ transparent: true });
    const mesh = new THREE.Mesh(new THREE.BoxGeometry(), ownMaterial);
    setOpacity(mesh, 0.35);
    expect(ownMaterial.opacity).toBeCloseTo(0.35);

    const childMaterial = new THREE.MeshBasicMaterial({ transparent: true });
    const letter = new THREE.Group();
    letter.add(new THREE.Mesh(new THREE.BoxGeometry(), childMaterial));
    setOpacity(letter, 0.2);
    expect(childMaterial.opacity).toBeCloseTo(0.2);
  });

  it('gives every state but Idle its own prop', () => {
    expect(POSE_PROPS.IDLE).toBeNull();
    const props = AGENT_STATUSES.filter((status) => status !== 'IDLE').map((status) => POSE_PROPS[status]);
    expect(props.every(Boolean)).toBe(true);
    expect(new Set(props).size).toBe(props.length);
  });

  it('keeps orbiting droplets for delegation, so other busy states cannot look like it', () => {
    for (const status of AGENT_STATUSES) {
      expect(orbitFor(defaultDroplet, status) !== null, status).toBe(status === 'WAITING_FOR_CHILDREN');
    }
    expect(orbitFor(defaultDroplet, 'CODING', ['#ff0000', '#00ff00'])).toEqual({ colors: ['#ff0000', '#00ff00'], delegating: true });
    const decorated: SuiDropletConfig = { ...defaultDroplet, particles: 'orbit_drops' };
    expect(orbitFor(decorated, 'IDLE')?.delegating).toBe(false);
    expect(orbitFor(decorated, 'PAUSED')).toBeNull();
  });

  it('lets closed zen eyes rest only when the droplet really is resting', () => {
    for (const status of AGENT_STATUSES) {
      const resting = status === 'IDLE' || status === 'PAUSED';
      expect(eyeStyle('calm_zen', status).kind === 'sleep', status).toBe(resting);
    }
    expect(eyeExpression('calm_zen', 'ROUTINE_CHECKING')).toBe('attentive');
  });

  it('squeezes the eyes while compacting and half closes them while rate limited', () => {
    expect(eyeStyle('cheerful', 'COMPACTING').kind).toBe('squeeze');
    const patient = eyeStyle('cheerful', 'RATE_LIMIT_WAITING');
    expect(patient.height).toBeLessThan(EYE_STYLES.cheerful.height * 0.7);
    expect(eyeStyle('cheerful', 'COMPACTING', true).kind).toBe('happy');
  });

  it('holds a still, distinct stance when motion is reduced', () => {
    for (const status of AGENT_STATUSES) {
      const early = { ...posture(createPosture(), status, 0.2, 1, true) };
      expect(posture(createPosture(), status, 7.7, 1, true), status).toEqual(early);
    }
    expect(posture(createPosture(), 'PAUSED', 0, 1, true).scaleY).toBeLessThan(1);
    expect(posture(createPosture(), 'HUMAN_TAKEOVER', 0, 1, true).x).toBeLessThan(-0.1);
  });
});

describe('small avatars', () => {
  it('draws a larger face with heavier lines, once per style', () => {
    for (const resting of RESTING_EXPRESSIONS) {
      const large = eyeStyle(resting, 'IDLE');
      const small = eyeStyle(resting, 'IDLE', false, true);
      expect(small.width, resting).toBeGreaterThan(large.width * 1.1);
      expect(small.stroke, resting).toBeGreaterThan(large.stroke * 1.3);
      expect(small).toBe(compactEyeStyle(large));
    }
  });

  it.each(DROPLET_SHAPES)('keeps compact, squeezed and patient eyes on the surface of %s', (shape) => {
    const styles = [
      ...Object.values(EYE_STYLES).map(compactEyeStyle),
      ...(['COMPACTING', 'RATE_LIMIT_WAITING'] as const).flatMap((status) => [
        eyeStyle('cheerful', status),
        eyeStyle('cheerful', status, false, true),
      ]),
    ];
    for (const style of styles) {
      for (const side of [-1, 1] as const) {
        const { patch, geometry } = getEyePlacement(shape, style, side);
        const positions = geometry.attributes.position as THREE.BufferAttribute;
        let highest = Number.NEGATIVE_INFINITY;
        const point = new THREE.Vector3();
        // Every fifth vertex is plenty: each one costs a raycast against the body.
        for (let index = 0; index < positions.count; index += 5) {
          point.fromBufferAttribute(positions, index).applyQuaternion(patch.quaternion).add(patch.center);
          highest = Math.max(highest, point.z - frontSurfaceZ(shape, point.x, point.y));
        }
        // Proud of the body (never buried), and never floating off it.
        expect(highest, `${style.kind} ${style.width} on ${shape}`).toBeGreaterThan(0.025);
        expect(highest, `${style.kind} ${style.width} on ${shape}`).toBeLessThan(0.11);
      }
    }
  }, 30_000);
});

/**
 * Runs the real scene through R3F, steps its frames, and projects every solid vertex through the
 * app's camera. A view is scissored to its slot, so anything outside the frustum is cut off.
 */
async function furthestReach(config: SuiDropletConfig, status: AgentStatus, compact: boolean) {
  const canvas = document.createElement('canvas');
  const renderer = { render: vi.fn(), setPixelRatio: vi.fn(), setSize: vi.fn(), domElement: canvas } as unknown as THREE.WebGLRenderer;
  const root = createRoot(canvas);
  await root.configure({ gl: renderer, frameloop: 'never', size: { width: 120, height: 120, top: 0, left: 0 } });
  let store: ReturnType<typeof root.render> | undefined;
  await act(async () => {
    store = root.render(
      <DropletScene config={config} status={status} record={createDropletRecord()} compact={compact} orbitColors={undefined} />,
    );
    await Promise.resolve();
  });

  const camera = new THREE.PerspectiveCamera(38, 1, 0.1, 40);
  camera.position.set(0, 0, 4.25);
  camera.updateMatrixWorld();
  // Soft glows fade to nothing before their quad ends, so they may overhang.
  const soft = getSoftGlowTexture();
  const bubble = getBubbleTexture();
  const point = new THREE.Vector3();
  let reach = 0;
  let culprit = '';
  let drawn = 0;
  for (let frame = 1; frame <= 36; frame += 1) {
    await act(async () => {
      store!.getState().advance(frame * 0.29);
    });
    const scene = store!.getState().scene;
    scene.updateMatrixWorld(true);
    scene.traverseVisible((node) => {
      const mesh = node as THREE.Mesh;
      if (!mesh.isMesh) return;
      const material = mesh.material as THREE.MeshBasicMaterial;
      if (material.map === soft || material.opacity < 0.2) return;
      drawn += 1;
      // A bubble's quad has empty corners; only its ring (about 80% of the half width) is painted.
      const shrink = material.map === bubble ? 0.62 : 1;
      const positions = mesh.geometry.attributes.position as THREE.BufferAttribute;
      for (let index = 0; index < positions.count; index += 1) {
        point.fromBufferAttribute(positions, index).multiplyScalar(shrink).applyMatrix4(mesh.matrixWorld).project(camera);
        const extent = Math.max(Math.abs(point.x), Math.abs(point.y));
        if (extent > reach) {
          reach = extent;
          culprit = `frame ${frame} ${mesh.geometry.type} ${String(material.color?.getHexString?.() ?? '')}`;
        }
      }
    });
  }
  await act(async () => {
    root.unmount();
    await Promise.resolve();
  });
  return { reach, culprit, drawn };
}

describe('nothing is cut off by the avatar slot', () => {
  // The squattest, the widest-lobed and the tallest silhouettes.
  const shapes: DropletShape[] = ['chubby_mochi', 'classic_tear', 'rain_spirit'];

  it.each(shapes)('keeps every pose and prop of a small %s inside the frame', async (shape) => {
    for (const status of AGENT_STATUSES) {
      const { reach, culprit, drawn } = await furthestReach({ ...defaultDroplet, shape }, status, true);
      expect(drawn, status).toBeGreaterThan(0);
      expect(reach, `${status}: ${culprit}`).toBeLessThanOrEqual(1);
    }
  }, 60_000);

  it('keeps every headgear inside the frame, antenna included', async () => {
    for (const headgear of ['lotus_leaf', 'dev_headphones', 'builder_helmet', 'ice_crown', 'bot_antenna'] as const) {
      for (const shape of ['classic_tear', 'rain_spirit'] as const) {
        const { reach, culprit } = await furthestReach({ ...defaultDroplet, shape, headgear }, 'IDLE', true);
        expect(reach, `${headgear} on ${shape}: ${culprit}`).toBeLessThanOrEqual(1);
      }
    }
  }, 60_000);

  it('runs every material through its frames', async () => {
    for (const material of ['aqua_glass', 'jelly_slime', 'plush_felt', 'cyber_mercury'] as const) {
      const { reach, culprit } = await furthestReach({ ...defaultDroplet, material }, 'IDLE', false);
      expect(reach, `${material}: ${culprit}`).toBeLessThanOrEqual(1);
    }
  }, 60_000);
});

describe('the flat droplet keeps up', () => {
  const paints = (container: HTMLElement, colour: string) => container.querySelectorAll(`[fill="${colour}"], [stroke="${colour}"]`).length;

  it('carries the same meaning as the 3D one', () => {
    const marker: Partial<Record<AgentStatus, string>> = {
      NEEDS_YOU: POSE_COLORS.alert,
      NEEDS_REVIEW: POSE_COLORS.check,
      VERIFYING: POSE_COLORS.scan,
      SELF_HEALING: POSE_COLORS.heal,
      HUMAN_TAKEOVER: POSE_COLORS.cursor,
      FAILOVER_SWITCHING: POSE_COLORS.swap,
      RATE_LIMIT_WAITING: POSE_COLORS.sand,
      PAUSED: POSE_COLORS.sleep,
    };
    for (const status of AGENT_STATUSES) {
      const view = render(<CssDroplet config={defaultDroplet} status={status} />);
      for (const [owner, colour] of Object.entries(marker)) {
        expect(paints(view.container, colour) > 0, `${status} shows ${owner}`).toBe(status === owner);
      }
      view.unmount();
    }
  });

  it('hides its needs-you badge where the surrounding UI already shows one', () => {
    const view = render(<CssDroplet config={defaultDroplet} status="NEEDS_YOU" hideAlert />);
    expect(paints(view.container, POSE_COLORS.alert)).toBe(0);
  });

  it('keeps an owner’s outfit on', () => {
    const plain = render(<CssDroplet config={defaultDroplet} status="IDLE" />);
    const bare = plain.container.querySelectorAll('svg *').length;
    plain.unmount();
    for (const headgear of ['lotus_leaf', 'dev_headphones', 'builder_helmet', 'ice_crown', 'bot_antenna'] as const) {
      const view = render(<CssDroplet config={{ ...defaultDroplet, headgear }} status="IDLE" />);
      expect(view.container.querySelectorAll('svg *').length, headgear).toBeGreaterThan(bare);
      view.unmount();
    }
  });
});
