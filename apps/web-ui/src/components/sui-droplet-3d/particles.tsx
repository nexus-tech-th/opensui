import { useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import * as THREE from 'three';
import { getMiniDropGeometry, getSoftGlowTexture } from './geometry';
import { useDropletMotion, useMotionClock } from './motion';
import { SharedGeometry } from './SharedGeometry';

function seeded(index: number, salt: number): number {
  const value = Math.sin(index * 127.1 + salt * 311.7) * 43758.5453;
  return value - Math.floor(value);
}

export function BubbleParticles({ color, count = 7 }: { color: string; count?: number }) {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  const hero = useDropletMotion().detail === 'full';
  const seeds = useMemo(() => Array.from({ length: count }, (_, index) => ({
    x: (seeded(index, 1) - 0.5) * 1.15,
    z: (seeded(index, 2) - 0.5) * 0.62,
    speed: 0.18 + seeded(index, 3) * 0.22,
    phase: seeded(index, 4) * Math.PI * 2,
    size: 0.022 + seeded(index, 5) * 0.032,
  })), [count]);

  useFrame((state) => {
    const time = clock(state.clock.elapsedTime);
    group.current?.children.forEach((child, index) => {
      const seed = seeds[index];
      const rise = ((time * seed.speed + seed.phase) % 1.6) / 1.6;
      child.position.set(seed.x + Math.sin(time * 1.7 + seed.phase) * 0.035, -0.72 + rise * 1.58, seed.z);
      const scale = seed.size * (0.75 + rise * 0.65);
      child.scale.setScalar(scale);
    });
  });

  return (
    <group ref={group}>
      {seeds.map((_, index) => (
        <mesh key={index}>
          <sphereGeometry args={[1, 10, 8]} />
          <meshPhysicalMaterial color={color} transparent opacity={0.46} roughness={0.05} clearcoat={1} transmission={hero ? 0.35 : 0} />
        </mesh>
      ))}
    </group>
  );
}

export function SparkleParticles({ color, jumping = false, count = 8 }: { color: string; jumping?: boolean; count?: number }) {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  const seeds = useMemo(() => Array.from({ length: count }, (_, index) => ({
    angle: seeded(index, 7) * Math.PI * 2,
    radius: 0.72 + seeded(index, 8) * 0.34,
    y: -0.28 + seeded(index, 9) * 1.15,
    phase: seeded(index, 10) * Math.PI * 2,
    size: 0.035 + seeded(index, 11) * 0.032,
  })), [count]);

  useFrame((state) => {
    const time = clock(state.clock.elapsedTime);
    group.current?.children.forEach((child, index) => {
      const seed = seeds[index];
      const pulse = 0.65 + Math.sin(time * 4.2 + seed.phase) * 0.35;
      const jump = jumping ? Math.abs(Math.sin(time * 5.4 + seed.phase)) * 0.14 : 0;
      child.position.set(Math.cos(seed.angle + time * 0.22) * seed.radius, seed.y + jump, Math.sin(seed.angle + time * 0.22) * seed.radius);
      child.rotation.set(time * 1.4 + seed.phase, time * 1.9, seed.angle);
      child.scale.setScalar(seed.size * Math.max(0.18, pulse));
    });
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

export function OrbitMiniDroplets({ colors, active = true }: { colors: string[]; active?: boolean }) {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  const geometry = getMiniDropGeometry();
  const drops = colors.slice(0, 6);

  useFrame((state) => {
    const time = clock(state.clock.elapsedTime);
    group.current?.children.forEach((child, index) => {
      const angle = time * (active ? 0.95 : 0.34) + (index / drops.length) * Math.PI * 2;
      // Wider than the widest body, so the workers visibly circle their parent. The ring is
      // tipped so they pass below the eyes in front and above them behind.
      const radius = 1.26;
      const depth = Math.sin(angle);
      child.position.set(Math.cos(angle) * radius, -0.46 - depth * 0.34 + Math.sin(time * 2 + index) * 0.05, depth * radius * 0.82);
      child.scale.setScalar(0.88 + depth * 0.18);
      child.rotation.z = Math.sin(time * 2.4 + index) * 0.14;
    });
  });

  return (
    <group ref={group}>
      {drops.map((color, index) => (
        <mesh key={`${color}-${index}`} renderOrder={5}>
          <SharedGeometry geometry={geometry} />
          <meshPhysicalMaterial
            color={color}
            emissive={color}
            emissiveIntensity={0.28}
            roughness={0.08}
            clearcoat={1}
            transparent
            opacity={0.78}
          />
        </mesh>
      ))}
    </group>
  );
}

export function SweatDrop() {
  const ref = useRef<THREE.Mesh>(null);
  const clock = useMotionClock();
  const hero = useDropletMotion().detail === 'full';
  useFrame((state) => {
    if (!ref.current) return;
    const time = clock(state.clock.elapsedTime);
    ref.current.position.y = 0.67 - ((time * 0.18) % 0.18);
    ref.current.scale.setScalar(0.09 + Math.sin(time * 9) * 0.008);
  });
  return (
    <mesh ref={ref} position={[0.47, 0.67, 0.47]} rotation={[0, 0, -0.18]}>
      <sphereGeometry args={[1, 14, 10]} />
      <meshPhysicalMaterial color="#9deaff" transparent opacity={0.8} roughness={0.05} clearcoat={1} transmission={hero ? 0.25 : 0} />
    </mesh>
  );
}

/** A glowing amber droplet hovering at the shoulder: "I need you." */
export function NeedsYouAlert() {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  useFrame((state) => {
    if (!group.current) return;
    const time = clock(state.clock.elapsedTime);
    group.current.position.y = 0.86 + Math.sin(time * 3.6) * 0.05;
    group.current.scale.setScalar(1.35 + Math.sin(time * 3.6) * 0.07);
  });
  return (
    <group ref={group} position={[0.84, 0.86, 0.3]}>
      <mesh renderOrder={5}>
        <planeGeometry args={[0.5, 0.5]} />
        <meshBasicMaterial map={getSoftGlowTexture()} color="#ffb020" transparent opacity={0.8} depthWrite={false} />
      </mesh>
      <mesh renderOrder={6}>
        <SharedGeometry geometry={getMiniDropGeometry()} />
        <meshPhysicalMaterial color="#ffab1f" emissive="#ff9500" emissiveIntensity={0.55} roughness={0.14} clearcoat={1} transparent />
      </mesh>
    </group>
  );
}

const Z_COLOR = '#8b93f8';

/** One slim round-ended Z: two bars and a diagonal. */
function ZLetter() {
  const bars: Array<{ position: [number, number, number]; turn: number; length: number }> = [
    { position: [0, 0.075, 0], turn: Math.PI / 2, length: 0.13 },
    { position: [0, 0, 0], turn: -0.72, length: 0.18 },
    { position: [0, -0.075, 0], turn: Math.PI / 2, length: 0.13 },
  ];
  return (
    <group>
      {bars.map((bar) => (
        <mesh key={bar.position[1]} position={bar.position} rotation={[0, 0, bar.turn]} renderOrder={5}>
          <capsuleGeometry args={[0.017, bar.length, 4, 10]} />
          <meshBasicMaterial color={Z_COLOR} transparent opacity={0.9} depthWrite={false} />
        </mesh>
      ))}
    </group>
  );
}

export function SleepZzz() {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  useFrame((state) => {
    const time = clock(state.clock.elapsedTime);
    group.current?.children.forEach((child, index) => {
      // Each letter drifts up and away, growing as it goes, then starts again.
      const phase = (time * 0.2 + index / 3) % 1;
      child.position.set(0.58 + phase * 0.42 + Math.sin(phase * 6.2) * 0.04, 0.5 + phase * 0.62, 0.4);
      child.scale.setScalar(0.5 + phase * 0.7);
      const opacity = Math.max(0.12, Math.sin(phase * Math.PI)) * 0.92;
      child.traverse((node) => {
        const material = (node as THREE.Mesh).material as THREE.MeshBasicMaterial | undefined;
        if (material) material.opacity = opacity;
      });
    });
  });
  return (
    <group ref={group}>
      <ZLetter />
      <ZLetter />
      <ZLetter />
    </group>
  );
}
