import { useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import * as THREE from 'three';
import type { AgentStatus, DropletShape, RestingExpression } from '../../types/protocol';
import { FACE_Y, faceDepths } from './geometry';
import { useDropletMotion } from './motion';
import type { Gaze } from './pointer';

function mouthPoints(expression: RestingExpression): THREE.Vector3[] {
  switch (expression) {
    case 'attentive':
      return [new THREE.Vector3(-0.15, -0.02, 0), new THREE.Vector3(0, -0.07, 0), new THREE.Vector3(0.15, -0.02, 0)];
    case 'curious':
      return [new THREE.Vector3(-0.14, -0.04, 0), new THREE.Vector3(0.01, -0.07, 0), new THREE.Vector3(0.16, 0.01, 0)];
    case 'proud':
      return [new THREE.Vector3(-0.18, -0.01, 0), new THREE.Vector3(0, -0.11, 0), new THREE.Vector3(0.2, 0.03, 0)];
    case 'calm_zen':
      return [new THREE.Vector3(-0.1, -0.03, 0), new THREE.Vector3(0, -0.06, 0), new THREE.Vector3(0.1, -0.03, 0)];
    case 'shy':
      return [new THREE.Vector3(-0.08, -0.03, 0), new THREE.Vector3(0, -0.075, 0), new THREE.Vector3(0.08, -0.03, 0)];
    case 'cool':
      return [new THREE.Vector3(-0.14, -0.04, 0), new THREE.Vector3(0, -0.045, 0), new THREE.Vector3(0.14, -0.04, 0)];
    case 'excited':
    case 'cheerful':
    default:
      return [new THREE.Vector3(-0.17, 0, 0), new THREE.Vector3(0, -0.13, 0), new THREE.Vector3(0.17, 0, 0)];
  }
}

const mouthCache = new Map<RestingExpression, THREE.TubeGeometry>();

function getMouthGeometry(expression: RestingExpression): THREE.TubeGeometry {
  let geometry = mouthCache.get(expression);
  if (!geometry) {
    const curve = new THREE.CatmullRomCurve3(mouthPoints(expression));
    geometry = new THREE.TubeGeometry(curve, 20, expression === 'shy' ? 0.014 : 0.019, 8, false);
    mouthCache.set(expression, geometry);
  }
  return geometry;
}

interface DropletFaceProps {
  shape: DropletShape;
  expression: RestingExpression;
  status: AgentStatus;
  accentColor: string;
  /** Mutable gaze shared with the DOM side; read every frame. */
  gaze: { gaze: Gaze };
  hovered?: boolean;
  celebrating?: boolean;
}

export function DropletFace({ shape, expression, status, accentColor, gaze, hovered = false, celebrating = false }: DropletFaceProps) {
  const { reduced } = useDropletMotion();
  const depth = faceDepths(shape);
  const leftEye = useRef<THREE.Group>(null);
  const rightEye = useRef<THREE.Group>(null);
  const leftPupil = useRef<THREE.Mesh>(null);
  const rightPupil = useRef<THREE.Mesh>(null);
  const blinkScale = useRef(1);
  const offset = useMemo(() => Math.random() * 4, []);
  const mouthGeometry = getMouthGeometry(expression);
  const pupilTarget = useRef({ x: 0, y: 0 });

  const restingClosed = !celebrating && (expression === 'calm_zen' || status === 'PAUSED');
  const excited = celebrating || expression === 'excited' || status === 'NEEDS_REVIEW';
  const eyeWhite = status === 'PAUSED' ? '#233047' : '#ffffff';

  useFrame((state, delta) => {
    const time = state.clock.elapsedTime + offset;
    const blinking = !reduced && time % 4.1 < 0.11;
    const target = restingClosed || blinking ? 0.09 : 1;
    blinkScale.current += (target - blinkScale.current) * (reduced ? 1 : Math.min(1, delta * 18));
    for (const eye of [leftEye.current, rightEye.current]) {
      if (eye) eye.scale.y = blinkScale.current;
    }
    const following = !reduced && status !== 'PAUSED';
    const ease = Math.min(1, delta * 12);
    pupilTarget.current.x += ((following ? gaze.gaze.x * 0.032 : 0) - pupilTarget.current.x) * ease;
    pupilTarget.current.y += ((following ? gaze.gaze.y * 0.024 : 0) - pupilTarget.current.y) * ease;
    for (const pupil of [leftPupil.current, rightPupil.current]) {
      if (!pupil) continue;
      pupil.position.x = pupilTarget.current.x;
      pupil.position.y = pupilTarget.current.y;
    }
  });

  return (
    <group position={[0, FACE_Y, 0]}>
      <group ref={leftEye} position={[-0.28, 0.13, depth.eye]}>
        <mesh scale={[0.13, 0.16, 0.045]}>
          <sphereGeometry args={[1, 20, 12]} />
          <meshStandardMaterial color={eyeWhite} roughness={0.28} />
        </mesh>
        <mesh ref={leftPupil} position={[0, 0, 0.038]} scale={[0.052, 0.074, 0.022]}>
          <sphereGeometry args={[1, 16, 10]} />
          <meshStandardMaterial color="#13243a" roughness={0.2} />
        </mesh>
        <mesh position={[0.026, 0.038, 0.056]} scale={[0.018, 0.022, 0.008]}>
          <sphereGeometry args={[1, 10, 8]} />
          <meshBasicMaterial color="#ffffff" />
        </mesh>
      </group>
      <group ref={rightEye} position={[0.28, 0.13, depth.eye]}>
        <mesh scale={[0.13, 0.16, 0.045]}>
          <sphereGeometry args={[1, 20, 12]} />
          <meshStandardMaterial color={eyeWhite} roughness={0.28} />
        </mesh>
        <mesh ref={rightPupil} position={[0, 0, 0.038]} scale={[0.052, 0.074, 0.022]}>
          <sphereGeometry args={[1, 16, 10]} />
          <meshStandardMaterial color="#13243a" roughness={0.2} />
        </mesh>
        <mesh position={[0.026, 0.038, 0.056]} scale={[0.018, 0.022, 0.008]}>
          <sphereGeometry args={[1, 10, 8]} />
          <meshBasicMaterial color="#ffffff" />
        </mesh>
      </group>

      {(expression === 'curious' || expression === 'proud' || expression === 'cool') && (
        <group position={[0, 0.32, depth.brow]}>
          <mesh position={[-0.27, expression === 'curious' ? 0.045 : 0, 0]} rotation={[0, 0, expression === 'cool' ? -0.06 : 0.14]}>
            <boxGeometry args={[0.18, 0.024, 0.018]} />
            <meshStandardMaterial color="#18304d" />
          </mesh>
          <mesh position={[0.27, expression === 'curious' ? -0.015 : 0, 0]} rotation={[0, 0, expression === 'cool' ? 0.06 : -0.14]}>
            <boxGeometry args={[0.18, 0.024, 0.018]} />
            <meshStandardMaterial color="#18304d" />
          </mesh>
        </group>
      )}

      {excited ? (
        <mesh position={[0, -0.18, depth.mouth]} scale={[0.105, 0.14, 0.035]}>
          <sphereGeometry args={[1, 20, 12]} />
          <meshStandardMaterial color="#43233f" roughness={0.35} />
        </mesh>
      ) : (
        <mesh geometry={mouthGeometry} position={[0, -0.15, depth.mouth]} dispose={null}>
          <meshStandardMaterial color="#18304d" roughness={0.38} />
        </mesh>
      )}

      {(hovered || celebrating || expression === 'shy' || expression === 'cheerful' || expression === 'excited') && (
        <group position={[0, -0.04, depth.blush]}>
          {[-0.43, 0.43].map((x) => (
            <mesh key={x} position={[x, 0, 0]} scale={[0.095, 0.047, 0.018]}>
              <sphereGeometry args={[1, 14, 8]} />
              <meshBasicMaterial color={accentColor} transparent opacity={expression === 'shy' || hovered ? 0.58 : 0.32} />
            </mesh>
          ))}
        </group>
      )}
    </group>
  );
}
