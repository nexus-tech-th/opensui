import { useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import * as THREE from 'three';
import type { AgentStatus, DropletShape, RestingExpression } from '../../types/protocol';
import { mixHex } from '../../lib/utils';
import { EYE_COLOR, eyeStyle, type EyeStyle } from './eyes';
import { getEyePlacement, getSoftGlowTexture, surfacePatch } from './geometry';
import { STILL_TIME, useDropletMotion } from './motion';
import type { Gaze } from './pointer';
import { SHAPE_SPECS } from './profiles';
import { SharedGeometry } from './SharedGeometry';

interface DropletFaceProps {
  shape: DropletShape;
  expression: RestingExpression;
  status: AgentStatus;
  accentColor: string;
  /** Mutable gaze shared with the DOM side; read every frame. */
  gaze: { gaze: Gaze };
  celebrating?: boolean;
  compact?: boolean;
}

/** Gaze travel across the body's surface, in droplet units. */
const GAZE_X = 0.048;
const GAZE_Y = 0.032;
const BLINK_EVERY = 4.3;
const BLINK_SECONDS = 0.16;

interface Attention {
  x: number;
  y: number;
  /** How much the eyes still follow the cursor, 0 to 1. */
  cursor: number;
}

/** Where a live state sends the eyes: at its prop, across its work, or back to you. */
function attend(out: Attention, status: AgentStatus, time: number): Attention {
  out.x = 0;
  out.y = 0;
  out.cursor = 1;
  switch (status) {
    case 'CODING':
    case 'VERIFYING':
      // Heads-down: the eyes drift softly across the work, like reading.
      out.x = Math.sin(time * 1.25) * 0.042;
      out.y = -0.014 + Math.sin(time * 2.5) * 0.008;
      out.cursor = 0.35;
      break;
    case 'PLANNING':
      out.x = 0.036 + Math.sin(time * 0.8) * 0.012;
      out.y = 0.032;
      out.cursor = 0.2;
      break;
    case 'ROUTINE_CHECKING':
      out.x = Math.sin(time * 0.9) * 0.05;
      out.cursor = 0.2;
      break;
    case 'WAITING_FOR_CHILDREN':
      // Keeping an eye on the nearest little worker as it circles by.
      out.x = Math.cos(time * 0.95) * 0.044;
      out.y = -0.014;
      out.cursor = 0.35;
      break;
    case 'HUMAN_TAKEOVER':
      out.x = 0.05;
      out.y = -0.012;
      out.cursor = 0.2;
      break;
    case 'WAITING_TEAMMATE':
    case 'RATE_LIMIT_WAITING':
      out.x = 0.04;
      out.y = 0.022;
      out.cursor = 0.25;
      break;
    case 'NEEDS_REVIEW': {
      // Mostly looking at you, with a proud little glance at the finished sheet.
      const glancing = Math.sin(time * 1.1) > 0.55;
      out.x = glancing ? 0.042 : 0;
      out.y = glancing ? 0.024 : 0;
      out.cursor = glancing ? 0.2 : 1;
      break;
    }
    case 'SELF_HEALING':
      out.y = -0.016;
      out.cursor = 0.4;
      break;
    default:
      break;
  }
  return out;
}

/**
 * Glossy jet black. `transparent` is deliberate even though the eyes are opaque: it keeps them out
 * of the buffer that transmissive glass refracts, which otherwise paints a ghost second pair of
 * eyes inside the droplet. The low environment intensity keeps reflections razor-thin, so no
 * bright rim can ever read as an eye white.
 */
function EyeMaterial() {
  return (
    <meshPhysicalMaterial
      color={EYE_COLOR}
      roughness={0.14}
      metalness={0}
      clearcoat={1}
      clearcoatRoughness={0.09}
      specularIntensity={0.3}
      envMapIntensity={0.16}
      transparent
    />
  );
}

/** Shy only: a whisper of translucent blush just under and outside each eye. */
function CheekGlow({ shape, style, color }: { shape: DropletShape; style: EyeStyle; color: string }) {
  const spec = SHAPE_SPECS[shape];
  const tint = mixHex(color, '#ff6f9f', 0.72);
  return (
    <>
      {[-1, 1].map((side) => {
        const patch = surfacePatch(shape, side * (style.spacing + 0.15) * spec.faceScale, spec.faceY + style.raise - 0.15, 0.1);
        return (
          <group key={side} position={patch.center} quaternion={patch.quaternion}>
            <mesh position={[0, 0, 0.03]} renderOrder={3}>
              <planeGeometry args={[0.36, 0.23]} />
              <meshBasicMaterial map={getSoftGlowTexture()} color={tint} transparent opacity={1} depthWrite={false} />
            </mesh>
          </group>
        );
      })}
    </>
  );
}

export function DropletFace({ shape, expression, status, accentColor, gaze, celebrating = false, compact = false }: DropletFaceProps) {
  const { reduced } = useDropletMotion();
  const style = eyeStyle(expression, status, celebrating, compact);
  const eyes = [getEyePlacement(shape, style, -1), getEyePlacement(shape, style, 1)];
  const leftEye = useRef<THREE.Group>(null);
  const rightEye = useRef<THREE.Group>(null);
  const look = useRef({ x: 0, y: 0 });
  const attention = useRef<Attention>({ x: 0, y: 0, cursor: 1 });
  const offset = useMemo(() => Math.random() * BLINK_EVERY, []);

  useFrame((state, delta) => {
    const time = state.clock.elapsedTime + offset;
    // Only open eyes blink; arcs are already closed. The lid is a pure function of the clock, so
    // a slow frame can never leave the eyes stuck shut as two flat dashes.
    const phase = time % BLINK_EVERY;
    const closed = style.kind === 'oval' && !reduced && phase < BLINK_SECONDS ? Math.sin((phase / BLINK_SECONDS) * Math.PI) : 0;

    const script = attend(attention.current, status, reduced ? STILL_TIME : time);
    const following = !reduced && style.kind !== 'sleep' ? script.cursor : 0;
    const asleep = style.kind === 'sleep';
    const targetX = asleep ? 0 : gaze.gaze.x * GAZE_X * following + script.x;
    const targetY = asleep ? 0 : gaze.gaze.y * GAZE_Y * following + script.y;
    const ease = reduced ? 1 : Math.min(1, delta * 10);
    look.current.x += (targetX - look.current.x) * ease;
    look.current.y += (targetY - look.current.y) * ease;

    for (let index = 0; index < 2; index += 1) {
      const eye = (index === 0 ? leftEye : rightEye).current;
      if (!eye) continue;
      const { center, tangent, bitangent } = eyes[index].patch;
      eye.position.copy(center).addScaledVector(tangent, look.current.x).addScaledVector(bitangent, look.current.y);
      eye.scale.y = 1 - closed * 0.86;
    }
  });

  return (
    <group>
      {eyes.map((eye, index) => (
        <group key={index} ref={index === 0 ? leftEye : rightEye} position={eye.patch.center} quaternion={eye.patch.quaternion}>
          <mesh renderOrder={4}>
            <SharedGeometry geometry={eye.geometry} />
            <EyeMaterial />
          </mesh>
        </group>
      ))}
      {style.cheeks && <CheekGlow shape={shape} style={style} color={accentColor} />}
    </group>
  );
}
