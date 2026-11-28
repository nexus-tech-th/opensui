import { useEffect, useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import * as THREE from 'three';
import type { AgentStatus, RestingExpression } from '../../types/protocol';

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

function createMouthGeometry(expression: RestingExpression): THREE.TubeGeometry {
  const curve = new THREE.CatmullRomCurve3(mouthPoints(expression));
  return new THREE.TubeGeometry(curve, 20, expression === 'shy' ? 0.014 : 0.019, 8, false);
}

interface DropletFaceProps {
  expression: RestingExpression;
  status: AgentStatus;
  accentColor: string;
}

export function DropletFace({ expression, status, accentColor }: DropletFaceProps) {
  const leftEye = useRef<THREE.Group>(null);
  const rightEye = useRef<THREE.Group>(null);
  const leftPupil = useRef<THREE.Mesh>(null);
  const rightPupil = useRef<THREE.Mesh>(null);
  const blinkScale = useRef(1);
  const offset = useMemo(() => Math.random() * 4, []);
  const mouthGeometry = useMemo(() => createMouthGeometry(expression), [expression]);

  useEffect(() => () => mouthGeometry.dispose(), [mouthGeometry]);

  const restingClosed = expression === 'calm_zen' || status === 'PAUSED';
  const excited = expression === 'excited' || status === 'NEEDS_REVIEW';
  const eyeWhite = status === 'PAUSED' ? '#233047' : '#ffffff';

  useFrame((state, delta) => {
    const time = state.clock.elapsedTime + offset;
    const blinkPhase = time % 4.1;
    const target = restingClosed || blinkPhase < 0.11 ? 0.09 : 1;
    blinkScale.current += (target - blinkScale.current) * Math.min(1, delta * 18);
    for (const eye of [leftEye.current, rightEye.current]) {
      if (eye) eye.scale.y = blinkScale.current;
    }
    const pointerX = status === 'PAUSED' ? 0 : state.pointer.x;
    const pointerY = status === 'PAUSED' ? 0 : state.pointer.y;
    for (const pupil of [leftPupil.current, rightPupil.current]) {
      if (!pupil) continue;
      pupil.position.x = pointerX * 0.025;
      pupil.position.y = pointerY * 0.018;
    }
  });

  return (
    <group position={[0, 0.1, 0.77]}>
      <group ref={leftEye} position={[-0.28, 0.13, 0]}>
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
      <group ref={rightEye} position={[0.28, 0.13, 0]}>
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
        <group position={[0, 0.32, 0.01]}>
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
        <mesh position={[0, -0.18, 0.018]} scale={[0.105, 0.14, 0.035]}>
          <sphereGeometry args={[1, 20, 12]} />
          <meshStandardMaterial color="#43233f" roughness={0.35} />
        </mesh>
      ) : (
        <mesh geometry={mouthGeometry} position={[0, -0.15, 0.02]}>
          <meshStandardMaterial color="#18304d" roughness={0.38} />
        </mesh>
      )}

      {(expression === 'shy' || expression === 'cheerful' || expression === 'excited') && (
        <group position={[0, -0.04, -0.005]}>
          {[-0.43, 0.43].map((x) => (
            <mesh key={x} position={[x, 0, 0]} scale={[0.095, 0.047, 0.018]}>
              <sphereGeometry args={[1, 14, 8]} />
              <meshBasicMaterial color={accentColor} transparent opacity={expression === 'shy' ? 0.58 : 0.32} />
            </mesh>
          ))}
        </group>
      )}
    </group>
  );
}
