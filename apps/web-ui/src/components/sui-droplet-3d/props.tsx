/**
 * The live-state props. Most are flat "stickers" that float beside the droplet: they stay crisp at
 * 40px, keep their own colours in every theme, and sit outside the squashing body so their shapes
 * never distort. The camera shows ±1.46 droplet units, so every sticker stays inside ±1.3.
 */
import { useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import * as THREE from 'three';
import type { DropletShape } from '../../types/protocol';
import { mixHex } from '../../lib/utils';
import { getBubbleTexture, getMiniDropGeometry, getSoftGlowTexture } from './geometry';
import { useMotionClock } from './motion';
import { POSE_COLORS, squeezePress } from './poses';
import { SHAPE_SPECS, profileBounds, radiusAt } from './profiles';
import { SharedGeometry } from './SharedGeometry';

function roundedRect(width: number, height: number, radius: number): THREE.Shape {
  const x = -width / 2;
  const y = -height / 2;
  const r = Math.min(radius, width / 2, height / 2);
  const shape = new THREE.Shape();
  shape.moveTo(x + r, y);
  shape.lineTo(x + width - r, y);
  shape.quadraticCurveTo(x + width, y, x + width, y + r);
  shape.lineTo(x + width, y + height - r);
  shape.quadraticCurveTo(x + width, y + height, x + width - r, y + height);
  shape.lineTo(x + r, y + height);
  shape.quadraticCurveTo(x, y + height, x, y + height - r);
  shape.lineTo(x, y + r);
  shape.quadraticCurveTo(x, y, x + r, y);
  return shape;
}

/** A copy of `shape` turned by `angle` radians and moved to (x, y). */
function placed(shape: THREE.Shape, x: number, y: number, angle = 0): THREE.Shape {
  const cos = Math.cos(angle);
  const sin = Math.sin(angle);
  return new THREE.Shape(
    shape.getPoints(10).map((point) => new THREE.Vector2(x + point.x * cos - point.y * sin, y + point.x * sin + point.y * cos)),
  );
}

function polygon(points: ReadonlyArray<readonly [number, number]>): THREE.Shape {
  const shape = new THREE.Shape();
  points.forEach(([x, y], index) => (index === 0 ? shape.moveTo(x, y) : shape.lineTo(x, y)));
  shape.closePath();
  return shape;
}

interface FlatProps {
  /**
   * A module-level shape, so a stable reference keeps three from rebuilding the geometry. Pieces
   * that share a colour and layer go in one array and cost one draw call.
   */
  shape?: THREE.Shape | THREE.Shape[];
  circle?: number;
  color: string;
  /** Paint order within the sticker layer; higher draws on top. */
  order?: number;
  opacity?: number;
  position?: [number, number, number];
  rotation?: number;
}

/** One flat, unlit, always-in-front piece of a sticker. */
function Flat({ shape, circle, color, order = 10, opacity = 1, position, rotation = 0 }: FlatProps) {
  return (
    <mesh renderOrder={order} position={position} rotation={[0, 0, rotation]}>
      {shape ? <shapeGeometry args={[shape, 10]} /> : <circleGeometry args={[circle ?? 0.1, 28]} />}
      <meshBasicMaterial color={color} transparent opacity={opacity} depthTest={false} depthWrite={false} toneMapped={false} />
    </mesh>
  );
}

export function setOpacity(node: THREE.Object3D, opacity: number): void {
  const own = (node as THREE.Mesh).material as THREE.MeshBasicMaterial | undefined;
  if (own) own.opacity = opacity;
  for (let index = 0; index < node.children.length; index += 1) {
    const material = (node.children[index] as THREE.Mesh).material as THREE.MeshBasicMaterial | undefined;
    if (material) material.opacity = opacity;
  }
}

/* -------------------------------------------------------------------------------- Needs You */

const BANG_BAR = roundedRect(0.095, 0.23, 0.047);

/** An amber "!" badge at the shoulder: "I need you." */
export function NeedsYouBadge() {
  const group = useRef<THREE.Group>(null);
  const halo = useRef<THREE.Mesh>(null);
  const clock = useMotionClock();
  useFrame((state) => {
    if (!group.current) return;
    const time = clock(state.clock.elapsedTime);
    const beat = Math.sin(time * 5.2);
    group.current.position.y = Math.sin(time * 2.6) * 0.035;
    group.current.scale.setScalar(1 + beat * 0.06);
    if (halo.current) (halo.current.material as THREE.MeshBasicMaterial).opacity = 0.55 + beat * 0.3;
  });
  return (
    <group ref={group}>
      <mesh ref={halo} renderOrder={9}>
        <planeGeometry args={[0.92, 0.92]} />
        <meshBasicMaterial map={getSoftGlowTexture()} color={POSE_COLORS.alert} transparent depthTest={false} depthWrite={false} toneMapped={false} />
      </mesh>
      <Flat circle={0.3} color={POSE_COLORS.paper} order={10} />
      <Flat circle={0.25} color={POSE_COLORS.alert} order={11} />
      <Flat shape={BANG_BAR} color={POSE_COLORS.paper} order={12} position={[0, 0.05, 0]} />
      <Flat circle={0.055} color={POSE_COLORS.paper} order={12} position={[0, -0.13, 0]} />
    </group>
  );
}

/* ----------------------------------------------------------------------------------- Review */

const SHEET_EDGE = roundedRect(0.5, 0.6, 0.11);
const SHEET = roundedRect(0.43, 0.53, 0.08);
const SHEET_LINES = [placed(roundedRect(0.27, 0.055, 0.027), 0, 0.13), placed(roundedRect(0.19, 0.055, 0.027), -0.04, 0.02)];
const TICK = [placed(roundedRect(0.048, 0.11, 0.024), -0.054, -0.018, 0.74), placed(roundedRect(0.048, 0.18, 0.024), 0.026, 0.008, -0.72)];

/** A finished sheet held up for review, with a green tick. */
export function ReviewCard() {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  useFrame((state) => {
    if (!group.current) return;
    const time = clock(state.clock.elapsedTime);
    group.current.position.y = Math.sin(time * 2.2) * 0.045;
    group.current.rotation.z = -0.12 + Math.sin(time * 1.4) * 0.05;
  });
  return (
    <group ref={group}>
      <Flat shape={SHEET_EDGE} color={POSE_COLORS.paperLine} order={10} />
      <Flat shape={SHEET} color={POSE_COLORS.paper} order={11} />
      <Flat shape={SHEET_LINES} color={POSE_COLORS.paperLine} order={12} />
      <group position={[0.14, -0.2, 0]}>
        <Flat circle={0.19} color={POSE_COLORS.paper} order={13} />
        <Flat circle={0.155} color={POSE_COLORS.check} order={14} />
        <Flat shape={TICK} color={POSE_COLORS.paper} order={15} />
      </group>
    </group>
  );
}

/* --------------------------------------------------------------------------------- Thinking */

const PUFFS = [
  { position: [-0.27, -0.24, 0] as [number, number, number], radius: 0.062 },
  { position: [-0.12, -0.06, 0] as [number, number, number], radius: 0.1 },
  { position: [0.1, 0.17, 0] as [number, number, number], radius: 0.2 },
];

/** Three thought puffs climbing away, popping one after another. */
export function ThoughtPuffs({ color, compact = false }: { color: string; compact?: boolean }) {
  const outline = compact ? 0.055 : 0.032;
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  useFrame((state) => {
    const puffs = group.current?.children;
    if (!puffs) return;
    const time = clock(state.clock.elapsedTime);
    for (let index = 0; index < puffs.length; index += 1) puffs[index].scale.setScalar(0.92 + 0.12 * Math.sin(time * 2.6 - index * 1.1));
  });
  return (
    <group ref={group}>
      {PUFFS.map((puff, index) => (
        <group key={puff.radius} position={puff.position}>
          <Flat circle={puff.radius + outline} color={color} order={10} />
          <Flat circle={puff.radius} color={POSE_COLORS.paper} order={11} />
          {index === 2 && [-0.085, 0, 0.085].map((x) => <Flat key={x} circle={0.03} color={color} order={12} position={[x, 0, 0]} />)}
        </group>
      ))}
    </group>
  );
}

/* -------------------------------------------------------------------------- Waiting teammate */

const BUBBLE_EDGE = [roundedRect(0.7, 0.44, 0.21), polygon([[-0.27, -0.1], [-0.36, -0.35], [-0.04, -0.2]])];
const BUBBLE = [roundedRect(0.63, 0.37, 0.18), polygon([[-0.23, -0.1], [-0.3, -0.27], [-0.07, -0.16]])];

/** A typing bubble: a teammate is writing back. */
export function TypingBubble({ color }: { color: string }) {
  const dots = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  useFrame((state) => {
    const children = dots.current?.children;
    if (!children) return;
    const time = clock(state.clock.elapsedTime);
    for (let index = 0; index < children.length; index += 1) {
      children[index].position.y = Math.max(0, Math.sin(time * 4.4 - index * 0.8)) * 0.06;
    }
  });
  return (
    <group>
      <Flat shape={BUBBLE_EDGE} color={color} order={10} />
      <Flat shape={BUBBLE} color={POSE_COLORS.paper} order={11} />
      <group ref={dots}>
        {[-0.15, 0, 0.15].map((x) => (
          <group key={x} position={[x, 0, 0]}>
            <Flat circle={0.052} color={color} order={12} />
          </group>
        ))}
      </group>
    </group>
  );
}

/* ------------------------------------------------------------------------------- Rate limit */

const GLASS_EDGE = polygon([[-0.19, 0.27], [0.19, 0.27], [0.045, 0], [0.19, -0.27], [-0.19, -0.27], [-0.045, 0]]);
const GLASS = polygon([[-0.14, 0.24], [0.14, 0.24], [0.012, 0.005], [0.14, -0.24], [-0.14, -0.24], [-0.012, 0.005]]);
const SAND_TOP = polygon([[-0.1, 0.165], [0.1, 0.165], [0, 0]]);
const SAND_PILE = polygon([[-0.12, 0], [0.12, 0], [0, 0.15]]);
const SAND_STREAM = roundedRect(0.024, 0.2, 0.012);
const GLASS_CAPS = [placed(roundedRect(0.47, 0.085, 0.04), 0, 0.29), placed(roundedRect(0.47, 0.085, 0.04), 0, -0.29)];
const FLOW_SECONDS = 3.8;
const FLIP_SECONDS = 0.55;

/** The sand runs out, the glass turns over, and the wait starts again. */
export function Hourglass() {
  const group = useRef<THREE.Group>(null);
  const top = useRef<THREE.Group>(null);
  const pile = useRef<THREE.Group>(null);
  const stream = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  useFrame((state) => {
    if (!group.current || !top.current || !pile.current || !stream.current) return;
    const cycle = (clock(state.clock.elapsedTime) + 1.1) % (FLOW_SECONDS + FLIP_SECONDS);
    const flipping = cycle > FLOW_SECONDS;
    const fallen = Math.min(1, cycle / FLOW_SECONDS);
    const turn = flipping ? (cycle - FLOW_SECONDS) / FLIP_SECONDS : 0;
    // Half a turn lands on a mirror image, so the reset to zero is invisible.
    group.current.rotation.z = turn * turn * (3 - 2 * turn) * Math.PI;
    top.current.scale.setScalar(Math.max(0.001, Math.sqrt(1 - fallen)));
    pile.current.scale.setScalar(Math.max(0.001, Math.sqrt(fallen)));
    stream.current.visible = !flipping && fallen < 0.98;
  });
  return (
    <group ref={group}>
      <Flat shape={GLASS_EDGE} color={POSE_COLORS.paperLine} order={10} />
      <Flat shape={GLASS} color={POSE_COLORS.paper} order={11} />
      <group ref={top}>
        <Flat shape={SAND_TOP} color={POSE_COLORS.sand} order={12} />
      </group>
      <group ref={pile} position={[0, -0.235, 0]}>
        <Flat shape={SAND_PILE} color={POSE_COLORS.sand} order={12} />
      </group>
      <group ref={stream}>
        <Flat shape={SAND_STREAM} color={POSE_COLORS.sand} order={12} position={[0, -0.12, 0]} />
      </group>
      <Flat shape={GLASS_CAPS} color={POSE_COLORS.wood} order={13} />
    </group>
  );
}

/* --------------------------------------------------------------------------- Human takeover */

const ARROW: ReadonlyArray<readonly [number, number]> = [
  [0, 0], [0, -0.46], [0.115, -0.355], [0.19, -0.53], [0.29, -0.485], [0.215, -0.315], [0.355, -0.315],
];
const CURSOR = polygon(ARROW);
/** The outline is the arrow stamped a hair away in eight directions, merged into one mesh. */
const CURSOR_EDGE = Array.from({ length: 8 }, (_, index) => {
  const angle = (index / 8) * Math.PI * 2;
  return placed(CURSOR, Math.cos(angle) * 0.042, Math.sin(angle) * 0.042);
});

/** A person's pointer: someone else has the controls now. */
export function HumanCursor() {
  const arrow = useRef<THREE.Group>(null);
  const ring = useRef<THREE.Mesh>(null);
  const clock = useMotionClock();
  useFrame((state) => {
    if (!arrow.current || !ring.current) return;
    const time = clock(state.clock.elapsedTime);
    const x = Math.sin(time * 1.1) * 0.05;
    const y = Math.sin(time * 2.2) * 0.035;
    arrow.current.position.set(x, y, 0);
    const click = (time * 0.7 + 0.1) % 1;
    ring.current.position.set(x, y, 0);
    ring.current.scale.setScalar(0.85 + click * 0.9);
    (ring.current.material as THREE.MeshBasicMaterial).opacity = Math.max(0, 1 - click * 1.35);
  });
  return (
    <group>
      <mesh ref={ring} renderOrder={9}>
        <ringGeometry args={[0.13, 0.17, 32]} />
        <meshBasicMaterial color={POSE_COLORS.cursor} transparent depthTest={false} depthWrite={false} toneMapped={false} />
      </mesh>
      <group ref={arrow}>
        <Flat shape={CURSOR_EDGE} color={POSE_COLORS.paper} order={10} />
        <Flat shape={CURSOR} color={POSE_COLORS.cursor} order={11} />
      </group>
    </group>
  );
}

/* ----------------------------------------------------------------------------- Self healing */

function plus(length: number, thickness: number): THREE.Shape[] {
  const bar = roundedRect(length, thickness, thickness * 0.46);
  return [bar, placed(bar, 0, 0, Math.PI / 2)];
}
const PLUS_EDGE = plus(0.27, 0.135);
const PLUS = plus(0.215, 0.08);
const PLUSES = [
  { x: -0.98, phase: 0.05, size: 1.05 },
  { x: 0.96, phase: 0.42, size: 0.86 },
  { x: -0.78, phase: 0.72, size: 0.7 },
];

/** Little plus signs rise while the droplet patches itself up. */
export function HealPluses({ boost = 1 }: { boost?: number }) {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  useFrame((state) => {
    const children = group.current?.children;
    if (!children) return;
    const time = clock(state.clock.elapsedTime);
    for (let index = 0; index < children.length; index += 1) {
      const plus = PLUSES[index];
      const rise = (time * 0.36 + plus.phase) % 1;
      children[index].position.set(plus.x, -0.42 + rise * 1.3, 0);
      children[index].scale.setScalar(plus.size * boost * (0.35 + 0.65 * Math.min(1, Math.sin(rise * Math.PI) * 2)));
    }
  });
  return (
    <group ref={group}>
      {PLUSES.map((plus) => (
        <group key={plus.phase}>
          <Flat shape={PLUS_EDGE} color={POSE_COLORS.paper} order={10} />
          <Flat shape={PLUS} color={POSE_COLORS.heal} order={11} />
        </group>
      ))}
    </group>
  );
}

function teardrop(width: number, height: number): THREE.Shape {
  const shape = new THREE.Shape();
  shape.moveTo(0, height * 0.62);
  shape.bezierCurveTo(width * 0.22, height * 0.28, width * 0.52, 0, width * 0.52, -height * 0.14);
  shape.bezierCurveTo(width * 0.52, -height * 0.52, -width * 0.52, -height * 0.52, -width * 0.52, -height * 0.14);
  shape.bezierCurveTo(-width * 0.52, 0, -width * 0.22, height * 0.28, 0, height * 0.62);
  return shape;
}

const SWEAT_EDGE = teardrop(0.23, 0.31);
const SWEAT = teardrop(0.16, 0.23);

/** One bead of effort sliding down the side of the head. */
export function SweatDrop() {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  useFrame((state) => {
    if (!group.current) return;
    const slide = (clock(state.clock.elapsedTime) * 0.42 + 0.2) % 1;
    group.current.position.set(0.66, 0.44 - slide * 0.26, 0);
    group.current.scale.setScalar(Math.min(1, Math.sin(slide * Math.PI) * 2.4));
  });
  return (
    <group ref={group} rotation={[0, 0, 0.24]}>
      <Flat shape={SWEAT_EDGE} color={POSE_COLORS.paper} order={10} />
      <Flat shape={SWEAT} color={POSE_COLORS.sweat} order={11} />
    </group>
  );
}

/* ------------------------------------------------------------------------------- Compaction */

function chevron(width: number, length: number): THREE.Shape[] {
  const bar = roundedRect(width, length, width / 2);
  return [placed(bar, 0, 0.082, 0.72), placed(bar, 0, -0.082, -0.72)];
}
const CHEVRON_EDGE = chevron(0.095, 0.27);
const CHEVRON = chevron(0.05, 0.225);

function Chevron({ color }: { color: string }) {
  return (
    <group>
      <Flat shape={CHEVRON_EDGE} color={POSE_COLORS.paper} order={10} />
      <Flat shape={CHEVRON} color={color} order={11} />
    </group>
  );
}

/** Arrows press in from both sides in time with the body's squeeze. */
export function SqueezeChevrons({ shape, color }: { shape: DropletShape; color: string }) {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  const height = SHAPE_SPECS[shape].faceY - 0.04;
  const reach = Math.min(1.17, radiusAt(shape, height) + 0.25);
  useFrame((state) => {
    const children = group.current?.children;
    if (!children) return;
    const x = reach - squeezePress(clock(state.clock.elapsedTime)) * 0.14;
    children[0].position.x = -x;
    children[1].position.x = x;
  });
  return (
    <group ref={group}>
      <group position={[-reach, height, 0]}>
        <Chevron color={color} />
      </group>
      <group position={[reach, height, 0]} rotation={[0, 0, Math.PI]}>
        <Chevron color={color} />
      </group>
    </group>
  );
}

/* ------------------------------------------------------------------------------ Verification */

/** Hairlines disappear at 40px, so small avatars draw their rings this much heavier. */
const HAIRLINE_BOOST = 2;

/** A bright checking ring sweeping up and down the whole body. */
export function ScanRing({ shape, compact = false }: { shape: DropletShape; compact?: boolean }) {
  const weight = compact ? HAIRLINE_BOOST : 1;
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  const depth = SHAPE_SPECS[shape].depth;
  // The body's radius at evenly spaced heights, so the frame loop only has to look one up.
  const path = useMemo(() => {
    const { top, bottom } = profileBounds(shape);
    const from = bottom + 0.17;
    const span = top - bottom - 0.55;
    const clearance = compact ? 0.075 : 0.085;
    return { from, span, radii: Array.from({ length: 49 }, (_, index) => radiusAt(shape, from + (index / 48) * span) + clearance) };
  }, [shape, compact]);
  useFrame((state) => {
    if (!group.current) return;
    // Phased so the frozen (reduced motion) frame rests the ring below the eyes.
    const sweep = 0.5 - 0.5 * Math.cos(clock(state.clock.elapsedTime) * 2.1 - 0.62);
    const radius = path.radii[Math.round(sweep * 48)];
    group.current.position.y = path.from + sweep * path.span;
    group.current.scale.set(radius, 1, radius * depth);
  });
  return (
    <group ref={group}>
      <mesh rotation={[Math.PI / 2, 0, 0]} renderOrder={5}>
        <torusGeometry args={[1, 0.024 * weight, 8, 96]} />
        <meshBasicMaterial color={POSE_COLORS.scan} transparent depthWrite={false} toneMapped={false} />
      </mesh>
      <mesh rotation={[Math.PI / 2, 0, 0]} renderOrder={5}>
        <torusGeometry args={[1, compact ? 0.082 : 0.075, 8, 96]} />
        <meshBasicMaterial color={POSE_COLORS.scan} transparent opacity={0.24} depthWrite={false} toneMapped={false} />
      </mesh>
    </group>
  );
}

/* ---------------------------------------------------------------------------------- Failover */

const SWAP_RADIUS = 1.17;
const SWAP_SWEEP = 2.25;

/** Two arrows chasing each other: one provider handing over to the next. */
export function SwapArrows({ color, compact = false }: { color: string; compact?: boolean }) {
  const weight = compact ? 1.6 : 1;
  // Heavier arrows take a slightly tighter orbit, so their heads stay inside the avatar slot.
  const radius = compact ? SWAP_RADIUS - 0.05 : SWAP_RADIUS;
  const spin = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  useFrame((state) => {
    // Phased so the frozen (reduced motion) frame shows an arrowhead side on, across the front.
    if (spin.current) spin.current.rotation.z = clock(state.clock.elapsedTime) * 2.1 + 1.41;
  });
  return (
    // Tipped so the near side passes below the eyes and the far side behind the head.
    <group position={[0, -0.36, 0]} rotation={[-Math.PI / 2 + 0.4, 0, 0]}>
      <group ref={spin}>
        {[POSE_COLORS.swap, color].map((tint, index) => (
          <group key={index} rotation={[0, 0, index * Math.PI]}>
            <mesh renderOrder={5}>
              <torusGeometry args={[radius, 0.04 * weight, 8, 48, SWAP_SWEEP]} />
              <meshBasicMaterial color={tint} transparent depthWrite={false} toneMapped={false} />
            </mesh>
            <mesh
              position={[Math.cos(SWAP_SWEEP) * radius, Math.sin(SWAP_SWEEP) * radius, 0]}
              rotation={[0, 0, SWAP_SWEEP]}
              renderOrder={5}
            >
              <coneGeometry args={[compact ? 0.13 : 0.115, compact ? 0.25 : 0.23, 16]} />
              <meshBasicMaterial color={tint} transparent depthWrite={false} toneMapped={false} />
            </mesh>
          </group>
        ))}
      </group>
    </group>
  );
}

/* ----------------------------------------------------------------------------------- Routine */

/** A quiet water ripple beneath a droplet on its routine rounds. */
export function RoutineRipple({ color, bottom, compact = false }: { color: string; bottom: number; compact?: boolean }) {
  const clock = useMotionClock();
  const group = useRef<THREE.Group>(null);
  const floor = compact ? 0.45 : 0;
  useFrame((state) => {
    const children = group.current?.children;
    if (!children) return;
    const time = clock(state.clock.elapsedTime);
    for (let index = 0; index < children.length; index += 1) {
      const phase = (time * 0.42 + index / children.length) % 1;
      children[index].scale.setScalar(0.7 + phase * 0.46);
      // On a small avatar the fading ring never drops so far that the pose loses its cue.
      ((children[index] as THREE.Mesh).material as THREE.MeshBasicMaterial).opacity = Math.max(floor, Math.min(1, (1 - phase) * 1.15));
    }
  });
  return (
    <group ref={group} position={[0, bottom + 0.13, 0]} rotation={[Math.PI / 2 - 0.4, 0, 0]}>
      {[0, 1].map((index) => (
        <mesh key={index} renderOrder={5}>
          <torusGeometry args={[1.07, 0.024 * (compact ? HAIRLINE_BOOST : 1), 8, 72]} />
          <meshBasicMaterial color={color} transparent opacity={0.6} depthWrite={false} toneMapped={false} />
        </mesh>
      ))}
    </group>
  );
}

/* ----------------------------------------------------------------------------------- Bubbles */

function seeded(index: number, salt: number): number {
  const value = Math.sin(index * 127.1 + salt * 311.7) * 43758.5453;
  return value - Math.floor(value);
}

/** Round soda bubbles rising past both sides of the body, never across the face. */
export function RisingBubbles({ color, count = 7, boost = 1 }: { color: string; count?: number; boost?: number }) {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  const rim = mixHex(color, '#0b3a66', 0.12);
  useFrame((state) => {
    const children = group.current?.children;
    if (!children) return;
    const time = clock(state.clock.elapsedTime);
    for (let index = 0; index < children.length; index += 1) {
      const side = index % 2 === 0 ? 1 : -1;
      const rise = (time * (0.3 + seeded(index, 3) * 0.2) + seeded(index, 4)) % 1;
      const lane = 0.84 + seeded(index, 1) * 0.3;
      children[index].position.set(side * (lane - rise * 0.16) + Math.sin(time * 2.1 + index) * 0.04, -0.74 + rise * 1.8, 0);
      const size = (0.12 + seeded(index, 5) * 0.12) * boost;
      children[index].scale.setScalar(size * Math.min(1, Math.sin(rise * Math.PI) * 2.2) * (0.75 + rise * 0.4));
    }
  });
  return (
    <group ref={group}>
      {Array.from({ length: count }, (_, index) => (
        <group key={index}>
          <mesh renderOrder={9}>
            <planeGeometry args={[1.6, 1.6]} />
            <meshBasicMaterial map={getBubbleTexture()} color={rim} transparent depthTest={false} depthWrite={false} toneMapped={false} />
          </mesh>
          <Flat circle={0.15} color={POSE_COLORS.paper} order={10} position={[-0.22, 0.24, 0]} />
        </group>
      ))}
    </group>
  );
}

/* ------------------------------------------------------------------------------------ Sleep */

/** Two bars and a diagonal, `thickness` wide. */
function zed(bar: number, slant: number, thickness: number): THREE.Shape[] {
  const flat = roundedRect(bar, thickness, thickness / 2);
  return [placed(flat, 0, 0.073), placed(flat, 0, -0.073), placed(roundedRect(slant, thickness, thickness / 2), 0, 0, 0.84)];
}
const Z_EDGE = zed(0.19, 0.235, 0.075);
const Z = zed(0.155, 0.2, 0.042);

/** One slim round-ended Z: two bars and a diagonal, with a pale edge so it reads on any theme. */
function ZLetter() {
  return (
    <group>
      <Flat shape={Z_EDGE} color={POSE_COLORS.paper} order={10} />
      <Flat shape={Z} color={POSE_COLORS.sleep} order={11} />
    </group>
  );
}

export function SleepZzz({ boost = 1 }: { boost?: number }) {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  useFrame((state) => {
    const letters = group.current?.children;
    if (!letters) return;
    const time = clock(state.clock.elapsedTime);
    for (let index = 0; index < letters.length; index += 1) {
      // Each letter drifts up and away, growing as it goes, then starts again.
      const phase = (time * 0.2 + index / letters.length) % 1;
      letters[index].position.set(0.56 + phase * 0.44 + Math.sin(phase * 6.2) * 0.04, 0.46 + phase * 0.6, 0);
      letters[index].scale.setScalar((0.62 + phase * 0.58) * boost);
      setOpacity(letters[index], Math.min(1, Math.sin(phase * Math.PI) * 2.2 + 0.18));
    }
  });
  return (
    <group ref={group}>
      <ZLetter />
      <ZLetter />
      <ZLetter />
    </group>
  );
}

/* ------------------------------------------------------------------------------- Delegation */

/** One little droplet per delegated worker, circling its parent. */
export function OrbitMiniDroplets({ colors, active = true, compact = false }: { colors: string[]; active?: boolean; compact?: boolean }) {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  const geometry = getMiniDropGeometry();

  useFrame((state) => {
    const children = group.current?.children;
    if (!children) return;
    const time = clock(state.clock.elapsedTime);
    // Wider than the widest body, so the workers visibly circle their parent. The ring is
    // tipped so they pass below the eyes in front and above them behind.
    const radius = compact ? 1.14 : 1.22;
    const size = compact ? 1.42 : 1.16;
    for (let index = 0; index < children.length; index += 1) {
      const angle = time * (active ? 0.95 : 0.34) + (index / children.length) * Math.PI * 2;
      const depth = Math.sin(angle);
      children[index].position.set(Math.cos(angle) * radius, -0.46 - depth * 0.34 + Math.sin(time * 2 + index) * 0.05, depth * radius * 0.82);
      children[index].scale.setScalar(size * (0.94 + depth * 0.12));
      children[index].rotation.z = Math.sin(time * 2.4 + index) * 0.14;
    }
  });

  return (
    <group ref={group}>
      {colors.map((color, index) => (
        <group key={`${color}-${index}`}>
          <mesh renderOrder={6}>
            <SharedGeometry geometry={geometry} />
            <meshPhysicalMaterial color={color} emissive={color} emissiveIntensity={0.34} roughness={0.1} clearcoat={1} transparent opacity={0.96} />
          </mesh>
          <mesh position={[-0.034, 0.008, 0.115]} renderOrder={7}>
            <circleGeometry args={[0.024, 14]} />
            <meshBasicMaterial color={POSE_COLORS.paper} transparent opacity={0.92} depthWrite={false} toneMapped={false} />
          </mesh>
        </group>
      ))}
    </group>
  );
}
