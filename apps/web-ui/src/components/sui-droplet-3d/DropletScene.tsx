import { useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import type { AgentStatus, SuiDropletConfig } from '../../types/protocol';
import { mixHex } from '../../lib/utils';
import { DragonFeatures, DropletEyewearMesh, DropletHeadgearMesh } from './accessories';
import { getStudioEnvironment } from './environment';
import { DropletFace } from './expressions';
import { getDropletGeometry, type DropletDetail } from './geometry';
import { DropletMotionContext, STILL_TIME, useDropletMotion, useMotionClock } from './motion';
import {
  BubbleParticles,
  DropletArms,
  NeedsYouAlert,
  OrbitMiniDroplets,
  SleepZzz,
  SparkleParticles,
  SweatDrop,
} from './particles';
import { gazeAngles } from './pointer';
import type { DropletRecord } from './viewRegistry';

export interface DropletSceneProps {
  config: SuiDropletConfig;
  status: AgentStatus;
  record: DropletRecord;
  detail?: DropletDetail;
  hovered?: boolean;
  spin?: boolean;
  scale?: number;
  reducedMotion?: boolean;
  celebrating?: boolean;
  /** One orbiting mini droplet per delegated worker, tinted by its provider. */
  orbitColors?: string[];
  /** Bump to give the droplet a springy poke. */
  nudge?: number;
}

/**
 * `lite` materials stay single-pass: any transmissive mesh makes three render the whole view
 * twice, which is wasted on a 44px avatar. Only hero droplets get real refraction.
 */
function BodyMaterial({ config, detail }: { config: SuiDropletConfig; detail: DropletDetail }) {
  const full = detail === 'full';
  if (config.material === 'jelly_slime') {
    return (
      <meshPhysicalMaterial
        key={`jelly-${detail}`}
        color={config.primary_color}
        emissive={config.primary_color}
        emissiveIntensity={full ? 0.08 : 0.18}
        roughness={0.16}
        transmission={full ? 0.34 : 0}
        thickness={full ? 0.82 : 0}
        transparent
        opacity={full ? 0.88 : 0.95}
        clearcoat={1}
        clearcoatRoughness={0.1}
        sheen={0.35}
        sheenColor={config.core_glow_color}
        envMapIntensity={0.75}
      />
    );
  }
  if (config.material === 'plush_felt') {
    return (
      <meshPhysicalMaterial
        key="plush"
        color={config.primary_color}
        roughness={0.96}
        metalness={0}
        // Sheen gives the soft velvet rim that reads as fuzzy felt.
        sheen={1}
        sheenRoughness={0.72}
        sheenColor={mixHex(config.accent_color, '#ffffff', 0.55)}
        envMapIntensity={0.34}
      />
    );
  }
  if (config.material === 'cyber_mercury') {
    return (
      <meshPhysicalMaterial
        key={`mercury-${detail}`}
        color={config.primary_color}
        emissive={config.accent_color}
        emissiveIntensity={0.05}
        metalness={0.94}
        roughness={full ? 0.11 : 0.17}
        clearcoat={1}
        clearcoatRoughness={0.04}
        iridescence={full ? 0.5 : 0.3}
        iridescenceIOR={1.6}
        envMapIntensity={1.35}
      />
    );
  }
  return (
    <meshPhysicalMaterial
      key={`glass-${detail}`}
      color={config.primary_color}
      emissive={config.primary_color}
      emissiveIntensity={full ? 0.07 : 0.2}
      roughness={full ? 0.045 : 0.07}
      metalness={full ? 0 : 0.04}
      transmission={full ? 0.72 : 0}
      thickness={full ? 1.18 : 0}
      ior={1.36}
      attenuationColor={config.core_glow_color}
      attenuationDistance={2.4}
      transparent
      opacity={full ? 0.88 : 0.93}
      clearcoat={1}
      clearcoatRoughness={0.04}
      iridescence={0.12}
      envMapIntensity={full ? 0.95 : 0.8}
    />
  );
}

/** Attaches the shared studio lighting to this view's private scene. */
function StudioEnvironment() {
  const gl = useThree((state) => state.gl);
  const scene = useThree((state) => state.scene);
  useLayoutEffect(() => {
    const environment = getStudioEnvironment(gl);
    if (!environment) return;
    scene.environment = environment;
    scene.environmentIntensity = 0.72;
    return () => {
      scene.environment = null;
    };
  }, [gl, scene]);
  return null;
}

/**
 * drei's View scissors to the full avatar slot. Narrowing it here, just before this view draws,
 * keeps droplets inside their scroll containers without distorting the projection.
 */
function ClipToDom({ record }: { record: DropletRecord }) {
  const scene = useThree((state) => state.scene);
  useLayoutEffect(() => {
    scene.onBeforeRender = (renderer) => {
      const clip = record.clip;
      if (clip === null) {
        renderer.setScissor(0, 0, 0, 0);
        return;
      }
      if (clip) {
        const canvas = renderer.domElement.getBoundingClientRect();
        renderer.setScissor(clip.left - canvas.left, canvas.bottom - clip.bottom, clip.right - clip.left, clip.bottom - clip.top);
      }
      record.onFirstPaint?.();
      record.onFirstPaint = null;
    };
    return () => {
      scene.onBeforeRender = () => {};
    };
  }, [record, scene]);
  return null;
}


function RoutineRadar({ color }: { color: string }) {
  const clock = useMotionClock();
  const group = useRef<THREE.Group>(null);
  useFrame((state) => {
    const time = clock(state.clock.elapsedTime);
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
  const clock = useMotionClock();
  const group = useRef<THREE.Group>(null);
  useFrame((state) => {
    const time = clock(state.clock.elapsedTime);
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
  const clock = useMotionClock();
  const ring = useRef<THREE.Mesh>(null);
  useFrame((state) => {
    if (!ring.current) return;
    ring.current.rotation.y = clock(state.clock.elapsedTime) * 2.8;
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
  const clock = useMotionClock();
  const glass = useDropletMotion().detail === 'full' ? 0.35 : 0;
  const group = useRef<THREE.Group>(null);
  useFrame((state) => {
    if (!group.current) return;
    group.current.rotation.z = Math.sin(clock(state.clock.elapsedTime) * 1.7) * 0.12;
  });
  return (
    <group ref={group} position={[0.56, 0.34, 0.5]} scale={0.72}>
      <mesh position={[0, 0.09, 0]} rotation={[Math.PI, 0, 0]}>
        <coneGeometry args={[0.11, 0.2, 16]} />
        <meshPhysicalMaterial color={color} transparent opacity={0.58} roughness={0.08} clearcoat={1} transmission={glass} />
      </mesh>
      <mesh position={[0, -0.09, 0]}>
        <coneGeometry args={[0.11, 0.2, 16]} />
        <meshPhysicalMaterial color={color} transparent opacity={0.58} roughness={0.08} clearcoat={1} transmission={glass} />
      </mesh>
      <mesh position={[0, -0.01, 0]}>
        <sphereGeometry args={[0.025, 8, 6]} />
        <meshBasicMaterial color="#ffd166" />
      </mesh>
    </group>
  );
}

function TeammateLink({ color }: { color: string }) {
  const clock = useMotionClock();
  const group = useRef<THREE.Group>(null);
  useFrame((state) => {
    const time = clock(state.clock.elapsedTime);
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
  const clock = useMotionClock();
  const ref = useRef<THREE.Mesh>(null);
  useFrame((state) => {
    if (!ref.current) return;
    const time = clock(state.clock.elapsedTime);
    ref.current.rotation.z = time * 2.4;
    ref.current.rotation.x = Math.PI / 2 + Math.sin(time * 1.4) * 0.12;
  });
  return (
    <mesh ref={ref} position={[0, -0.02, 0]}>
      <torusGeometry args={[0.86, 0.018, 8, 64]} />
      <meshStandardMaterial color={color} emissive={color} emissiveIntensity={0.72} transparent opacity={0.78} />
    </mesh>
  );
}

export function DropletScene({
  config,
  status,
  record,
  detail = 'lite',
  hovered = false,
  spin = false,
  scale = 0.82,
  reducedMotion = false,
  celebrating = false,
  orbitColors,
  nudge = 0,
}: DropletSceneProps) {
  const root = useRef<THREE.Group>(null);
  const core = useRef<THREE.Mesh>(null);
  const spring = useRef({ value: 0, velocity: 0 });
  const geometry = getDropletGeometry(config.shape, detail);
  const motion = useMemo(() => ({ reduced: reducedMotion, detail }), [reducedMotion, detail]);

  // A damped spring supplies the squash-and-stretch whenever something grabs the droplet's attention.
  const wantsAttention = status === 'NEEDS_YOU' || status === 'NEEDS_REVIEW' || celebrating;
  useEffect(() => {
    if (hovered) spring.current.velocity += 3.1;
  }, [hovered]);
  useEffect(() => {
    if (wantsAttention) spring.current.velocity += 4.2;
  }, [wantsAttention]);
  useEffect(() => {
    if (nudge > 0) spring.current.velocity += 4.8;
  }, [nudge]);

  useFrame((state, delta) => {
    if (!root.current) return;
    const time = reducedMotion ? STILL_TIME : state.clock.elapsedTime;
    const jelly = config.material === 'jelly_slime' ? 1.45 : 1;
    const active = status === 'CODING' || status === 'VERIFYING' || status === 'SELF_HEALING' || status === 'NEEDS_REVIEW';
    const frequency = status === 'PAUSED' ? 0.82 : active ? 4.1 : 1.55;
    const amplitude = (status === 'PAUSED' ? 0.012 : active ? 0.047 : 0.026) * jelly * (hovered ? 1.35 : 1);
    const breath = reducedMotion ? 0 : Math.sin(time * frequency);

    // Semi-implicit Euler; the step is capped so a long pause cannot fling the spring.
    const step = Math.min(delta, 1 / 30);
    const poke = spring.current;
    if (reducedMotion) {
      poke.value = 0;
      poke.velocity = 0;
    } else {
      poke.velocity += (-150 * poke.value - 10.5 * poke.velocity) * step;
      poke.value += poke.velocity * step;
    }

    const squishX = 1 + breath * amplitude + poke.value * 0.1;
    const squishY = 1 - breath * amplitude * 0.78 - poke.value * 0.12;
    const squishZ = 1 + breath * amplitude * 0.62 + poke.value * 0.07;
    const hopping = !reducedMotion && (status === 'NEEDS_REVIEW' || status === 'NEEDS_YOU' || celebrating);
    const jump = hopping ? Math.abs(Math.sin(time * (celebrating ? 6.4 : 5.2))) * (status === 'NEEDS_YOU' ? 0.06 : 0.095) : 0;
    const sleepyDrop = status === 'PAUSED' ? -0.08 : status === 'RATE_LIMIT_WAITING' ? -0.06 : 0;
    const compactScale = status === 'COMPACTING' ? 0.88 + Math.sin(time * 3.2) * 0.025 : 1;
    const takeoverStep = status === 'HUMAN_TAKEOVER' ? 0.16 : 0;
    const healingShake = !reducedMotion && status === 'SELF_HEALING' ? Math.sin(time * 26) * 0.012 : 0;
    const bob = reducedMotion ? 0 : Math.sin(time * (active ? 2.4 : 1.2)) * 0.025;

    root.current.scale.set(squishX * scale * compactScale, squishY * scale * compactScale, squishZ * scale * compactScale);
    root.current.position.x = healingShake + takeoverStep;
    root.current.position.y = -0.08 + bob + jump + sleepyDrop;

    const following = !reducedMotion && status !== 'PAUSED';
    const look = following ? gazeAngles(record.gaze) : { yaw: 0, pitch: 0 };
    // The studio preview shows off both sides by swaying, without ever turning its face away.
    const idleSway = reducedMotion ? 0 : spin ? Math.sin(time * 0.7) * 0.55 : Math.sin(time * 0.42) * 0.035;
    // Frame-rate independent smoothing, so tracking feels the same at 28 and 90 fps.
    const ease = reducedMotion ? 1 : 1 - Math.exp(-Math.min(delta, 0.1) * 7);
    root.current.rotation.y += (look.yaw + idleSway - root.current.rotation.y) * ease;
    root.current.rotation.x += (look.pitch - root.current.rotation.x) * ease;
    const lean = status === 'WAITING_TEAMMATE' ? 0.1 : 0;
    root.current.rotation.z += (lean - root.current.rotation.z) * ease;

    if (core.current) {
      const corePulse = reducedMotion ? 0 : status === 'PLANNING' || status === 'COMPACTING' ? 0.22 : 0.1;
      core.current.scale.setScalar(1 + Math.sin(time * (status === 'SELF_HEALING' ? 8 : 2.6)) * corePulse);
    }
  });

  const full = detail === 'full';
  const delegating = (orbitColors?.length ?? 0) > 0 || status === 'WAITING_FOR_CHILDREN';
  const showBubbles = config.particles === 'bubbles' || status === 'CODING';
  const showSparkles = celebrating || config.particles === 'sparkles' || status === 'NEEDS_REVIEW';
  const showOrbiters = config.particles === 'orbit_drops' || delegating;
  const healing = status === 'SELF_HEALING';
  const coreColor = healing ? '#ffb45f' : config.core_glow_color;

  return (
    <DropletMotionContext.Provider value={motion}>
      <ClipToDom record={record} />
      <StudioEnvironment />
      <ambientLight intensity={0.34} />
      <hemisphereLight args={['#f2fcff', '#7a9fc0', 0.55]} />
      <directionalLight position={[2.8, 4.2, 3.5]} intensity={1.15} />
      <pointLight position={[-2.2, 1.2, 2.4]} intensity={0.7} color={config.core_glow_color} />
      <group ref={root}>
        <mesh geometry={geometry} dispose={null}>
          <BodyMaterial config={config} detail={detail} />
        </mesh>
        {config.material === 'plush_felt' && (
          <mesh geometry={geometry} scale={[1.03, 1.03, 1.03]} dispose={null}>
            <meshBasicMaterial color={config.accent_color} transparent opacity={0.17} side={THREE.BackSide} depthWrite={false} />
          </mesh>
        )}
        <mesh ref={core} position={[0, -0.08, 0.03]}>
          <sphereGeometry args={[0.31, full ? 24 : 16, full ? 16 : 12]} />
          <meshBasicMaterial color={coreColor} transparent opacity={config.material === 'plush_felt' ? 0.13 : full ? 0.28 : 0.2} depthWrite={false} />
        </mesh>
        <pointLight position={[0, -0.05, 0.1]} intensity={healing ? 1.3 : 0.55} color={coreColor} distance={2.2} />
        {config.shape === 'sui_dragon_chibi' && <DragonFeatures accentColor={config.accent_color} />}
        <DropletFace
          shape={config.shape}
          expression={config.resting_expression}
          status={status}
          accentColor={config.accent_color}
          gaze={record}
          hovered={hovered}
          celebrating={celebrating}
        />
        <DropletHeadgearMesh headgear={config.headgear} accentColor={config.accent_color} />
        <DropletEyewearMesh shape={config.shape} eyewear={config.eyewear} accentColor={config.accent_color} />
        <DropletArms color={config.primary_color} waving={status === 'NEEDS_YOU' || celebrating} />
        {showBubbles && <BubbleParticles color={config.core_glow_color} count={full ? 9 : 5} />}
        {showSparkles && (
          <SparkleParticles
            color={status === 'NEEDS_REVIEW' ? '#a7f3d0' : celebrating ? '#ffd76a' : config.accent_color}
            jumping={status === 'NEEDS_REVIEW' || celebrating}
            count={full ? 10 : 6}
          />
        )}
        {showOrbiters && (
          <OrbitMiniDroplets active={delegating} colors={orbitColors?.length ? orbitColors : ['#ff9f68', '#7dd3fc', '#c4b5fd']} />
        )}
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
      </group>
      {/* Outside the squashing body so the sleepy letters keep their shape as they float away. */}
      {status === 'PAUSED' && <SleepZzz />}
    </DropletMotionContext.Provider>
  );
}
