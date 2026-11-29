import { useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import * as THREE from 'three';
import type { AgentStatus, DropletShape, RestingExpression } from '../../types/protocol';
import { mixHex } from '../../lib/utils';
import { EYE_COLOR, eyeStyle, isWorkingStatus, type EyeStyle } from './eyes';
import { getEyePlacement, getSoftGlowTexture, surfacePatch } from './geometry';
import { useDropletMotion } from './motion';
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
}

/** Gaze travel across the body's surface, in droplet units. */
const GAZE_X = 0.048;
const GAZE_Y = 0.032;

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

export function DropletFace({ shape, expression, status, accentColor, gaze, celebrating = false }: DropletFaceProps) {
  const { reduced } = useDropletMotion();
  const style = eyeStyle(expression, status, celebrating);
  const eyes = [getEyePlacement(shape, style, -1), getEyePlacement(shape, style, 1)];
  const leftEye = useRef<THREE.Group>(null);
  const rightEye = useRef<THREE.Group>(null);
  const openness = useRef(1);
  const look = useRef({ x: 0, y: 0 });
  const offset = useMemo(() => Math.random() * 4, []);
  const working = isWorkingStatus(status);

  useFrame((state, delta) => {
    const time = state.clock.elapsedTime + offset;
    // Only open eyes blink; arcs are already closed.
    const blinking = style.kind === 'oval' && !reduced && time % 4.3 < 0.12;
    openness.current += ((blinking ? 0.12 : 1) - openness.current) * (reduced ? 1 : Math.min(1, delta * 22));

    const awake = !reduced && style.kind !== 'sleep';
    let targetX = awake ? gaze.gaze.x * GAZE_X : 0;
    let targetY = awake ? gaze.gaze.y * GAZE_Y : 0;
    if (working && !reduced) {
      // Heads-down: the eyes drift softly across the work, like reading.
      targetX = targetX * 0.35 + Math.sin(time * 1.25) * 0.042;
      targetY = targetY * 0.35 - 0.014 + Math.sin(time * 2.5) * 0.008;
    }
    const ease = reduced ? 1 : Math.min(1, delta * 10);
    look.current.x += (targetX - look.current.x) * ease;
    look.current.y += (targetY - look.current.y) * ease;

    [leftEye.current, rightEye.current].forEach((eye, index) => {
      if (!eye) return;
      const { center, tangent, bitangent } = eyes[index].patch;
      eye.position.copy(center).addScaledVector(tangent, look.current.x).addScaledVector(bitangent, look.current.y);
      eye.scale.y = openness.current;
    });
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
