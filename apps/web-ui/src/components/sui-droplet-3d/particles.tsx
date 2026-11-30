import { useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import * as THREE from 'three';
import { useMotionClock } from './motion';

function seeded(index: number, salt: number): number {
  const value = Math.sin(index * 127.1 + salt * 311.7) * 43758.5453;
  return value - Math.floor(value);
}

export function SparkleParticles({ color, jumping = false, count = 8 }: { color: string; jumping?: boolean; count?: number }) {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  const seeds = useMemo(() => Array.from({ length: count }, (_, index) => ({
    angle: seeded(index, 7) * Math.PI * 2,
    radius: 0.86 + seeded(index, 8) * 0.34,
    y: -0.28 + seeded(index, 9) * 1.15,
    phase: seeded(index, 10) * Math.PI * 2,
    size: 0.05 + seeded(index, 11) * 0.045,
  })), [count]);

  useFrame((state) => {
    const children = group.current?.children;
    if (!children) return;
    const time = clock(state.clock.elapsedTime);
    for (let index = 0; index < children.length; index += 1) {
      const child = children[index];
      const seed = seeds[index];
      const pulse = 0.65 + Math.sin(time * 4.2 + seed.phase) * 0.35;
      const jump = jumping ? Math.abs(Math.sin(time * 5.4 + seed.phase)) * 0.14 : 0;
      child.position.set(Math.cos(seed.angle + time * 0.22) * seed.radius, seed.y + jump, Math.sin(seed.angle + time * 0.22) * seed.radius);
      child.rotation.set(time * 1.4 + seed.phase, time * 1.9, seed.angle);
      child.scale.setScalar(seed.size * Math.max(0.18, pulse));
    }
  });

  return (
    <group ref={group}>
      {seeds.map((_, index) => (
        <mesh key={index}>
          <octahedronGeometry args={[1, 0]} />
          <meshStandardMaterial color={color} emissive={color} emissiveIntensity={jumping ? 1.25 : 0.65} roughness={0.18} transparent />
        </mesh>
      ))}
    </group>
  );
}
