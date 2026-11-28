import { useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import * as THREE from 'three';
import { getMiniDropGeometry } from './geometry';
import { useDropletMotion, useMotionClock } from './motion';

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
      {seeds.map((seed, index) => (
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
      {seeds.map((seed, index) => (
        <mesh key={index}>
          <octahedronGeometry args={[1, 0]} />
          <meshStandardMaterial color={color} emissive={color} emissiveIntensity={jumping ? 1.25 : 0.65} roughness={0.18} />
        </mesh>
      ))}
    </group>
  );
}

export function OrbitMiniDroplets({ colors, active = true }: { colors: string[]; active?: boolean }) {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  const geometry = getMiniDropGeometry();
  const drops = colors.length > 0 ? colors.slice(0, 6) : ['#ff9f68', '#7dd3fc', '#c4b5fd'];

  useFrame((state) => {
    const time = clock(state.clock.elapsedTime);
    group.current?.children.forEach((child, index) => {
      const angle = time * (active ? 1.15 : 0.38) + (index / drops.length) * Math.PI * 2;
      // Wider than the widest body, so the workers visibly circle their parent.
      const radius = 1.2 + (index % 2) * 0.07;
      child.position.set(Math.cos(angle) * radius, -0.12 + Math.sin(time * 2 + index) * 0.11, Math.sin(angle) * radius * 0.78);
      child.rotation.z = Math.sin(time * 2.4 + index) * 0.16;
    });
  });

  return (
    <group ref={group}>
      {drops.map((color, index) => (
        <mesh key={`${color}-${index}`} geometry={geometry} dispose={null}>
          <meshPhysicalMaterial color={color} emissive={color} emissiveIntensity={0.18} roughness={0.2} transparent opacity={0.9} />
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

export function DropletArms({ color, waving }: { color: string; waving: boolean }) {
  const clock = useMotionClock();
  const rightArm = useRef<THREE.Mesh>(null);
  const leftArm = useRef<THREE.Mesh>(null);
  useFrame((state) => {
    const time = clock(state.clock.elapsedTime);
    if (rightArm.current) {
      rightArm.current.rotation.z = waving ? -1.05 + Math.sin(time * 8) * 0.46 : -0.62 + Math.sin(time * 1.8) * 0.05;
    }
    if (leftArm.current) {
      leftArm.current.rotation.z = waving ? 1.0 - Math.sin(time * 8) * 0.42 : 0.62 - Math.sin(time * 1.8) * 0.05;
    }
  });
  return (
    <group>
      <mesh ref={leftArm} position={[-0.69, -0.1, 0.08]} rotation={[0.12, 0, 0.62]}>
        <capsuleGeometry args={[0.065, 0.34, 8, 14]} />
        <meshStandardMaterial color={color} roughness={0.45} transparent opacity={0.92} />
      </mesh>
      <mesh ref={rightArm} position={[0.69, -0.1, 0.08]} rotation={[0.12, 0, -0.62]}>
        <capsuleGeometry args={[0.065, 0.34, 8, 14]} />
        <meshStandardMaterial color={color} roughness={0.45} transparent opacity={0.92} />
      </mesh>
    </group>
  );
}

export function NeedsYouAlert({ accentColor }: { accentColor: string }) {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  useFrame((state) => {
    if (!group.current) return;
    const time = clock(state.clock.elapsedTime);
    group.current.position.y = 1.28 + Math.sin(time * 5.2) * 0.045;
    group.current.rotation.z = Math.sin(time * 4.1) * 0.08;
  });
  return (
    <group ref={group} position={[0.36, 1.28, 0.28]}>
      <mesh scale={[0.18, 0.18, 0.07]}>
        <sphereGeometry args={[1, 18, 12]} />
        <meshStandardMaterial color="#fff7cf" emissive={accentColor} emissiveIntensity={0.16} roughness={0.28} />
      </mesh>
      <mesh position={[0, 0.035, 0.074]}>
        <cylinderGeometry args={[0.025, 0.025, 0.14, 10]} />
        <meshBasicMaterial color="#b45309" />
      </mesh>
      <mesh position={[0, -0.08, 0.074]}>
        <sphereGeometry args={[0.03, 10, 8]} />
        <meshBasicMaterial color="#b45309" />
      </mesh>
    </group>
  );
}

const Z_COLOR = '#6c7cf0';

function ZLetter() {
  return (
    <group>
      <mesh position={[0, 0.08, 0]}>
        <boxGeometry args={[0.18, 0.04, 0.03]} />
        <meshBasicMaterial color={Z_COLOR} transparent opacity={0.9} depthWrite={false} />
      </mesh>
      <mesh rotation={[0, 0, 0.72]}>
        <boxGeometry args={[0.22, 0.04, 0.03]} />
        <meshBasicMaterial color={Z_COLOR} transparent opacity={0.9} depthWrite={false} />
      </mesh>
      <mesh position={[0, -0.08, 0]}>
        <boxGeometry args={[0.18, 0.04, 0.03]} />
        <meshBasicMaterial color={Z_COLOR} transparent opacity={0.9} depthWrite={false} />
      </mesh>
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
      const phase = (time * 0.24 + index / 3) % 1;
      child.position.set(0.5 + phase * 0.34 + Math.sin(phase * 6.2) * 0.04, 0.6 + phase * 0.56, 0.4);
      child.scale.setScalar(0.45 + phase * 0.7);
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
