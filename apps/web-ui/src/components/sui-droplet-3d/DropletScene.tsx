import { useEffect, useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import * as THREE from 'three';
import type { AgentStatus, SuiDropletConfig } from '../../types/protocol';
import { DragonFeatures, DropletEyewearMesh, DropletHeadgearMesh } from './accessories';
import { DropletFace } from './expressions';
import { createDropletGeometry } from './geometry';
import {
  BubbleParticles,
  DropletArms,
  NeedsYouAlert,
  OrbitMiniDroplets,
  SleepZzz,
  SparkleParticles,
  SweatDrop,
} from './particles';

interface DropletSceneProps {
  config: SuiDropletConfig;
  status: AgentStatus;
  hovered?: boolean;
  spin?: boolean;
  scale?: number;
}

function BodyMaterial({ config }: { config: SuiDropletConfig }) {
  if (config.material === 'jelly_slime') {
    return (
      <meshPhysicalMaterial
        color={config.primary_color}
        emissive={config.core_glow_color}
        emissiveIntensity={0.08}
        roughness={0.16}
        transmission={0.34}
        thickness={0.82}
        transparent
        opacity={0.84}
        clearcoat={0.9}
        clearcoatRoughness={0.12}
      />
    );
  }
  if (config.material === 'plush_felt') {
    return <meshStandardMaterial color={config.primary_color} roughness={0.96} metalness={0} />;
  }
  if (config.material === 'cyber_mercury') {
    return (
      <meshPhysicalMaterial
        color={config.primary_color}
        emissive={config.accent_color}
        emissiveIntensity={0.06}
        metalness={0.72}
        roughness={0.16}
        clearcoat={1}
        clearcoatRoughness={0.04}
        envMapIntensity={1.6}
      />
    );
  }
  return (
    <meshPhysicalMaterial
      color={config.primary_color}
      emissive={config.core_glow_color}
      emissiveIntensity={0.06}
      roughness={0.055}
      transmission={0.72}
      thickness={1.18}
      ior={1.36}
      transparent
      opacity={0.8}
      clearcoat={1}
      clearcoatRoughness={0.04}
      envMapIntensity={1.2}
    />
  );
}


function RoutineRadar({ color }: { color: string }) {
  const group = useRef<THREE.Group>(null);
  useFrame((state) => {
    const time = state.clock.elapsedTime;
    group.current?.children.forEach((child, index) => {
      const phase = (time * 0.55 + index / 3) % 1;
      child.scale.setScalar(0.55 + phase * 0.62);
      child.position.y = -0.42 + phase * 0.18;
    });
  });
  return (
    <group ref={group} rotation={[Math.PI / 2, 0, 0]}>
      {[0, 1, 2].map((index) => (
        <mesh key={index}>
          <torusGeometry args={[0.82, 0.012, 8, 48]} />
          <meshBasicMaterial color={color} transparent opacity={0.24} />
        </mesh>
      ))}
    </group>
  );
}

function ThoughtBubbles({ color }: { color: string }) {
  const group = useRef<THREE.Group>(null);
  useFrame((state) => {
    const time = state.clock.elapsedTime;
    group.current?.children.forEach((child, index) => {
      child.position.y = 0.72 + index * 0.16 + Math.sin(time * 1.8 + index) * 0.025;
      child.position.x = -0.52 - index * 0.1 + Math.cos(time * 1.2 + index) * 0.018;
    });
  });
  return (
    <group ref={group}>
      {[0.052, 0.068, 0.086].map((size, index) => (
        <mesh key={index} position={[-0.52 - index * 0.1, 0.72 + index * 0.16, 0.34]} scale={[size, size, size]}>
          <sphereGeometry args={[1, 12, 8]} />
          <meshBasicMaterial color={color} transparent opacity={0.52 - index * 0.08} />
        </mesh>
      ))}
    </group>
  );
}

function FailoverRing({ accentColor }: { accentColor: string }) {
  const ring = useRef<THREE.Mesh>(null);
  useFrame((state) => {
    if (!ring.current) return;
    ring.current.rotation.y = state.clock.elapsedTime * 2.8;
    ring.current.rotation.x = Math.PI / 2.7;
  });
  return (
    <group>
      <mesh ref={ring}>
        <torusGeometry args={[0.88, 0.024, 8, 56]} />
        <meshStandardMaterial color="#ff9f68" emissive="#ff9f68" emissiveIntensity={0.45} transparent opacity={0.82} />
      </mesh>
      <mesh rotation={[Math.PI / 2.7, 0.8, 0]}>
        <torusGeometry args={[0.8, 0.015, 8, 56]} />
        <meshStandardMaterial color={accentColor} emissive={accentColor} emissiveIntensity={0.35} transparent opacity={0.62} />
      </mesh>
    </group>
  );
}

function Hourglass({ color }: { color: string }) {
  const group = useRef<THREE.Group>(null);
  useFrame((state) => {
    if (!group.current) return;
    group.current.rotation.z = Math.sin(state.clock.elapsedTime * 1.7) * 0.12;
  });
  return (
    <group ref={group} position={[0.56, 0.34, 0.5]} scale={0.72}>
      <mesh position={[0, 0.09, 0]} rotation={[Math.PI, 0, 0]}>
        <coneGeometry args={[0.11, 0.2, 16]} />
        <meshPhysicalMaterial color={color} transparent opacity={0.55} roughness={0.08} transmission={0.35} />
      </mesh>
      <mesh position={[0, -0.09, 0]}>
        <coneGeometry args={[0.11, 0.2, 16]} />
        <meshPhysicalMaterial color={color} transparent opacity={0.55} roughness={0.08} transmission={0.35} />
      </mesh>
      <mesh position={[0, -0.01, 0]}>
        <sphereGeometry args={[0.025, 8, 6]} />
        <meshBasicMaterial color="#ffd166" />
      </mesh>
    </group>
  );
}

function TeammateLink({ color }: { color: string }) {
  const group = useRef<THREE.Group>(null);
  useFrame((state) => {
    const time = state.clock.elapsedTime;
    group.current?.children.forEach((child, index) => {
      child.position.x = 0.62 + index * 0.14;
      child.position.y = 0.12 + Math.sin(time * 2.2 + index * 0.8) * 0.045;
      child.scale.setScalar(0.034 + index * 0.006);
    });
  });
  return (
    <group ref={group}>
      {[0, 1, 2, 3].map((index) => (
        <mesh key={index}>
          <sphereGeometry args={[1, 10, 8]} />
          <meshBasicMaterial color={color} transparent opacity={0.44 + index * 0.1} />
        </mesh>
      ))}
    </group>
  );
}

function VerificationRing({ color }: { color: string }) {
  const ref = useRef<THREE.Mesh>(null);
  useFrame((state) => {
    if (!ref.current) return;
    ref.current.rotation.z = state.clock.elapsedTime * 2.4;
    ref.current.rotation.x = Math.PI / 2 + Math.sin(state.clock.elapsedTime * 1.4) * 0.12;
  });
  return (
    <mesh ref={ref} position={[0, -0.02, 0]}>
      <torusGeometry args={[0.86, 0.018, 8, 64]} />
      <meshStandardMaterial color={color} emissive={color} emissiveIntensity={0.72} transparent opacity={0.78} />
    </mesh>
  );
}

export function DropletScene({ config, status, hovered = false, spin = false, scale = 0.82 }: DropletSceneProps) {
  const root = useRef<THREE.Group>(null);
  const core = useRef<THREE.Mesh>(null);
  const geometry = useMemo(() => createDropletGeometry(config.shape), [config.shape]);
  useEffect(() => () => geometry.dispose(), [geometry]);

  useFrame((state, delta) => {
    if (!root.current) return;
    const time = state.clock.elapsedTime;
    const jelly = config.material === 'jelly_slime' ? 1.45 : 1;
    const active = status === 'CODING' || status === 'VERIFYING' || status === 'SELF_HEALING' || status === 'NEEDS_REVIEW';
    const frequency = status === 'PAUSED' ? 0.82 : active ? 4.1 : 1.55;
    const amplitude = (status === 'PAUSED' ? 0.012 : active ? 0.047 : 0.026) * jelly * (hovered ? 1.35 : 1);
    const breath = Math.sin(time * frequency);
    const squishX = 1 + breath * amplitude;
    const squishY = 1 - breath * amplitude * 0.78;
    const squishZ = 1 + breath * amplitude * 0.62;
    const jump = status === 'NEEDS_REVIEW' ? Math.abs(Math.sin(time * 5.2)) * 0.085 : 0;
    const sleepyDrop = status === 'PAUSED' ? -0.08 : status === 'RATE_LIMIT_WAITING' ? -0.06 : 0;
    const compactScale = status === 'COMPACTING' ? 0.88 + Math.sin(time * 3.2) * 0.025 : 1;
    const takeoverStep = status === 'HUMAN_TAKEOVER' ? 0.16 : 0;
    const healingShake = status === 'SELF_HEALING' ? Math.sin(time * 26) * 0.012 : 0;

    root.current.scale.set(squishX * scale * compactScale, squishY * scale * compactScale, squishZ * scale * compactScale);
    root.current.position.x = healingShake + takeoverStep;
    root.current.position.y = -0.08 + Math.sin(time * (active ? 2.4 : 1.2)) * 0.025 + jump + sleepyDrop;
    const pointerTurn = status === 'PAUSED' ? 0 : state.pointer.x * 0.18;
    const pointerTilt = status === 'PAUSED' ? 0 : -state.pointer.y * 0.07;
    const spinTurn = spin ? time * 0.72 : Math.sin(time * 0.42) * 0.035;
    root.current.rotation.y += (pointerTurn + spinTurn - root.current.rotation.y) * Math.min(1, delta * 7);
    root.current.rotation.x += (pointerTilt - root.current.rotation.x) * Math.min(1, delta * 7);
    const lean = status === 'WAITING_TEAMMATE' ? 0.1 : 0;
    root.current.rotation.z += (lean - root.current.rotation.z) * Math.min(1, delta * 5);

    if (core.current) {
      const corePulse = status === 'PLANNING' || status === 'COMPACTING' ? 0.22 : 0.1;
      const coreScale = 1 + Math.sin(time * (status === 'SELF_HEALING' ? 8 : 2.6)) * corePulse;
      core.current.scale.setScalar(coreScale);
    }
  });

  const showBubbles = config.particles === 'bubbles' || status === 'CODING';
  const showSparkles = config.particles === 'sparkles' || status === 'NEEDS_REVIEW';
  const showOrbiters = config.particles === 'orbit_drops' || status === 'WAITING_FOR_CHILDREN';
  const healing = status === 'SELF_HEALING';
  const coreColor = healing ? '#ffb45f' : config.core_glow_color;

  return (
    <>
      <ambientLight intensity={0.68} />
      <hemisphereLight args={['#e9fbff', '#7aa4c5', 0.86]} />
      <directionalLight position={[2.8, 4.2, 3.5]} intensity={1.28} />
      <pointLight position={[-2.2, 1.2, 2.4]} intensity={0.9} color={config.core_glow_color} />
      <group ref={root}>
        <mesh geometry={geometry} castShadow receiveShadow>
          <BodyMaterial config={config} />
        </mesh>
        {config.material === 'plush_felt' && (
          <mesh geometry={geometry} scale={[1.025, 1.025, 1.025]}>
            <meshBasicMaterial color={config.accent_color} transparent opacity={0.15} side={THREE.BackSide} depthWrite={false} />
          </mesh>
        )}
        <mesh ref={core} position={[0, -0.08, 0.03]} scale={[1, 1, 1]}>
          <sphereGeometry args={[0.31, 24, 16]} />
          <meshBasicMaterial color={coreColor} transparent opacity={config.material === 'plush_felt' ? 0.13 : 0.28} depthWrite={false} />
        </mesh>
        <pointLight position={[0, -0.05, 0.1]} intensity={healing ? 1.3 : 0.55} color={coreColor} distance={2.2} />
        {config.shape === 'sui_dragon_chibi' && <DragonFeatures accentColor={config.accent_color} />}
        <DropletFace expression={config.resting_expression} status={status} accentColor={config.accent_color} />
        <DropletHeadgearMesh headgear={config.headgear} accentColor={config.accent_color} />
        <DropletEyewearMesh eyewear={config.eyewear} accentColor={config.accent_color} />
        <DropletArms color={config.primary_color} waving={status === 'NEEDS_YOU'} />
        {showBubbles && <BubbleParticles color={config.core_glow_color} />}
        {showSparkles && <SparkleParticles color={status === 'NEEDS_REVIEW' ? '#a7f3d0' : config.accent_color} jumping={status === 'NEEDS_REVIEW'} />}
        {showOrbiters && <OrbitMiniDroplets active={status === 'WAITING_FOR_CHILDREN'} colors={['#ff9f68', '#7dd3fc', '#c4b5fd']} />}
        {status === 'ROUTINE_CHECKING' && <RoutineRadar color={config.core_glow_color} />}
        {status === 'PLANNING' && <ThoughtBubbles color={config.core_glow_color} />}
        {status === 'VERIFYING' && <VerificationRing color={config.accent_color} />}
        {status === 'FAILOVER_SWITCHING' && <FailoverRing accentColor={config.accent_color} />}
        {status === 'RATE_LIMIT_WAITING' && <Hourglass color={config.core_glow_color} />}
        {status === 'WAITING_TEAMMATE' && <TeammateLink color={config.accent_color} />}
        {healing && (
          <>
            <SweatDrop />
            <mesh position={[0, 0.05, 0]} scale={[1.05, 1.05, 1.05]}>
              <sphereGeometry args={[1, 28, 18]} />
              <meshBasicMaterial color="#ffb45f" transparent opacity={0.09} depthWrite={false} />
            </mesh>
          </>
        )}
        {status === 'NEEDS_YOU' && <NeedsYouAlert accentColor={config.accent_color} />}
        {status === 'PAUSED' && <SleepZzz />}
      </group>
    </>
  );
}
