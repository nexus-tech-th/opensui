import { useEffect, useLayoutEffect, useMemo, useRef, type ReactNode } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import type { AgentStatus, SuiDropletConfig } from '../../types/protocol';
import { mixHex } from '../../lib/utils';
import { DragonFeatures, DropletEyewearMesh, DropletHeadgearMesh } from './accessories';
import { getStudioEnvironment, subscribeStudioEnvironment, type StudioVariant } from './environment';
import { DropletFace } from './expressions';
import { eyeExpression, eyeStyle, isWorkingStatus } from './eyes';
import { getDropletGeometry, getFeltTexture, getSoftGlowTexture, type DropletDetail } from './geometry';
import { DropletMotionContext, STILL_TIME } from './motion';
import { SparkleParticles } from './particles';
import { gazeAngles } from './pointer';
import { createPosture, posture } from './posture';
import { POSE_PROPS, orbitFor } from './poses';
import { profileBounds } from './profiles';
import {
  HealPluses,
  Hourglass,
  HumanCursor,
  NeedsYouBadge,
  OrbitMiniDroplets,
  ReviewCard,
  RisingBubbles,
  RoutineRipple,
  ScanRing,
  SleepZzz,
  SqueezeChevrons,
  SwapArrows,
  SweatDrop,
  ThoughtPuffs,
  TypingBubble,
} from './props';
import { SharedGeometry } from './SharedGeometry';
import { FeltFuzz, JellyBubbles, RimLight } from './surface';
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
  /** Set when the surrounding UI already shows its own needs-you badge. */
  hideAlert?: boolean;
  /** Small avatars get a larger face and chunkier props, so both stay legible. */
  compact?: boolean;
}

/**
 * `lite` materials stay single-pass: any transmissive mesh makes three render the whole view
 * twice, which is wasted on a 40px avatar. Only hero droplets get real refraction.
 */
function BodyMaterial({ config, detail }: { config: SuiDropletConfig; detail: DropletDetail }) {
  const full = detail === 'full';
  if (config.material === 'jelly_slime') {
    return (
      <meshPhysicalMaterial
        key={`jelly-${detail}`}
        color={config.primary_color}
        emissive={config.primary_color}
        emissiveIntensity={full ? 0.22 : 0.26}
        roughness={0.3}
        transmission={full ? 0.18 : 0}
        thickness={full ? 0.9 : 0}
        attenuationColor={config.primary_color}
        attenuationDistance={1.2}
        transparent
        opacity={full ? 0.98 : 0.99}
        clearcoat={1}
        clearcoatRoughness={0.16}
        sheen={0.55}
        sheenColor={config.core_glow_color}
        envMapIntensity={0.46}
      />
    );
  }
  if (config.material === 'plush_felt') {
    return (
      <meshPhysicalMaterial
        key="plush"
        color={config.primary_color}
        emissive={config.primary_color}
        emissiveIntensity={0.12}
        roughness={0.97}
        metalness={0}
        // Sheen gives the soft velvet rim; the speckle bump reads as woven fibre.
        sheen={1}
        sheenRoughness={0.42}
        sheenColor={mixHex(config.primary_color, '#ffffff', 0.62)}
        bumpMap={getFeltTexture()}
        bumpScale={full ? 0.55 : 0.24}
        envMapIntensity={0.3}
      />
    );
  }
  if (config.material === 'cyber_mercury') {
    return (
      <meshPhysicalMaterial
        key={`mercury-${detail}`}
        // A lighter tint keeps polished metal bright instead of muddy.
        color={mixHex(config.primary_color, '#ffffff', 0.2)}
        emissive={config.primary_color}
        emissiveIntensity={0.05}
        metalness={0.96}
        roughness={full ? 0.07 : 0.13}
        clearcoat={1}
        clearcoatRoughness={0.04}
        iridescence={full ? 0.5 : 0.34}
        iridescenceIOR={1.55}
        envMapIntensity={1.18}
      />
    );
  }
  return (
    <meshPhysicalMaterial
      key={`glass-${detail}`}
      color={config.primary_color}
      emissive={config.primary_color}
      emissiveIntensity={full ? 0.12 : 0.18}
      roughness={full ? 0.05 : 0.08}
      metalness={0}
      transmission={full ? 0.46 : 0}
      thickness={full ? 1.3 : 0}
      ior={1.34}
      attenuationColor={config.primary_color}
      attenuationDistance={1.35}
      transparent
      opacity={full ? 0.97 : 0.95}
      clearcoat={1}
      clearcoatRoughness={0.03}
      envMapIntensity={0.95}
    />
  );
}

const CORE_STRENGTH: Record<SuiDropletConfig['material'], number> = {
  aqua_glass: 0.46,
  jelly_slime: 0.24,
  plush_felt: 0.07,
  cyber_mercury: 0.12,
};

/** Attaches the shared studio lighting to this view's private scene, recovering on WebGL context restore. */
function StudioEnvironment({ variant }: { variant: StudioVariant }) {
  const gl = useThree((state) => state.gl);
  const scene = useThree((state) => state.scene);
  useLayoutEffect(() => {
    const attach = () => {
      const environment = getStudioEnvironment(gl, variant);
      scene.environment = environment;
      if (environment) scene.environmentIntensity = 0.82;
    };
    attach();
    const unsubscribe = subscribeStudioEnvironment(gl, (event) => {
      if (event === 'lost') {
        scene.environment = null;
      } else {
        attach();
      }
    });
    return () => {
      unsubscribe();
      scene.environment = null;
    };
  }, [gl, scene, variant]);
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


/** Where each sticker floats, in droplet units. The camera shows ±1.46, so all stay in frame. */
function Sticker({ at, compact, children }: { at: [number, number]; compact: boolean; children: ReactNode }) {
  return (
    <group position={[at[0], at[1], 0]} scale={compact ? 1.22 : 1}>
      {children}
    </group>
  );
}

export function DropletScene({
  config,
  status,
  record,
  detail = 'lite',
  hovered = false,
  spin = false,
  scale = 1.04,
  reducedMotion = false,
  celebrating = false,
  orbitColors,
  nudge = 0,
  hideAlert = false,
  compact = false,
}: DropletSceneProps) {
  const root = useRef<THREE.Group>(null);
  const core = useRef<THREE.Mesh>(null);
  const spring = useRef({ value: 0, velocity: 0 });
  const geometry = getDropletGeometry(config.shape, detail);
  const motion = useMemo(() => ({ reduced: reducedMotion, detail }), [reducedMotion, detail]);
  const look = eyeExpression(config.resting_expression, status, celebrating);
  const asleep = eyeStyle(config.resting_expression, status, celebrating).kind === 'sleep';
  const pose = useRef(createPosture());

  // A damped spring supplies the squash-and-stretch whenever something grabs the droplet's attention.
  const wantsAttention = status === 'NEEDS_YOU' || status === 'NEEDS_REVIEW' || celebrating;
  useEffect(() => {
    if (hovered) spring.current.velocity += 2.6;
  }, [hovered]);
  useEffect(() => {
    if (wantsAttention) spring.current.velocity += 3.6;
  }, [wantsAttention]);
  useEffect(() => {
    if (nudge > 0) spring.current.velocity += 4.4;
  }, [nudge]);

  useFrame((state, delta) => {
    if (!root.current) return;
    const time = reducedMotion ? STILL_TIME : state.clock.elapsedTime;
    const jelly = config.material === 'jelly_slime' ? 1.4 : 1;
    const active = isWorkingStatus(status) || status === 'SELF_HEALING' || status === 'NEEDS_REVIEW';
    // Sleep and calm both breathe slowly and deeply. A bouncing coder and a squeezing compactor
    // already move, so their breath stays out of the way.
    const frequency = asleep ? 0.85 : active ? 3.2 : 1.45;
    const rhythmic = status === 'CODING' || status === 'COMPACTING';
    const amplitude = (asleep ? 0.02 : rhythmic ? 0.006 : active ? 0.028 : 0.017) * jelly * (hovered ? 1.3 : 1);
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

    const stance = posture(pose.current, status, time, jelly, reducedMotion);
    const squishX = (1 + breath * amplitude + poke.value * 0.09) * stance.scaleX;
    const squishY = (1 - breath * amplitude * 0.8 - poke.value * 0.11) * stance.scaleY;
    const squishZ = (1 + breath * amplitude * 0.6 + poke.value * 0.06) * stance.scaleX;
    const hopping = !reducedMotion && (status === 'NEEDS_REVIEW' || status === 'NEEDS_YOU' || celebrating);
    const jump = hopping ? Math.abs(Math.sin(time * (celebrating ? 6.2 : 4.4))) * (celebrating ? 0.1 : 0.06) : 0;
    const proudBounce = !reducedMotion && look === 'proud' && status === 'IDLE' ? Math.max(0, Math.sin(time * 2.2)) ** 2 * 0.045 : 0;
    const bob = reducedMotion ? 0 : Math.sin(time * (active ? 2.1 : 1.1)) * 0.022;

    root.current.scale.set(squishX * scale, squishY * scale, squishZ * scale);
    root.current.position.x = stance.x;
    root.current.position.y = -0.02 + bob + jump + proudBounce + stance.y;

    const following = !reducedMotion && !asleep;
    const gaze = following ? gazeAngles(record.gaze) : { yaw: 0, pitch: 0 };
    // The studio preview shows off both sides by swaying, without ever turning its face away.
    const idleSway = reducedMotion ? 0 : spin ? Math.sin(time * 0.62) * 0.17 : Math.sin(time * 0.42) * 0.03;
    // Swaying and chasing the cursor at once would turn an eye round the side.
    const follow = spin ? 0.4 : 1;
    // Frame-rate independent smoothing, so tracking feels the same at 28 and 90 fps.
    const ease = reducedMotion ? 1 : 1 - Math.exp(-Math.min(delta, 0.1) * 7);
    root.current.rotation.y += (gaze.yaw * follow + idleSway + stance.yaw - root.current.rotation.y) * ease;
    root.current.rotation.x += (gaze.pitch * follow - root.current.rotation.x) * ease;
    const tilt = stance.roll + (look === 'curious' ? -0.13 : 0);
    root.current.rotation.z += (tilt - root.current.rotation.z) * ease;

    if (core.current) {
      const thinking = isWorkingStatus(status) || status === 'COMPACTING';
      const pulse = reducedMotion ? 0 : thinking ? 0.16 : 0.05;
      core.current.scale.setScalar(1 + Math.sin(time * (status === 'SELF_HEALING' ? 8 : thinking ? 2.8 : 1.4)) * pulse);
    }
  });

  const full = detail === 'full';
  const working = isWorkingStatus(status);
  const prop = POSE_PROPS[status];
  const orbit = orbitFor(config, status, orbitColors);
  const healing = status === 'SELF_HEALING';
  const coreColor = healing ? '#ffb45f' : config.core_glow_color;
  const coreStrength = CORE_STRENGTH[config.material] * (working || healing ? 1.35 : status === 'PAUSED' ? 0.5 : 1);
  const { bottom } = profileBounds(config.shape);
  // Deep enough to read on the pale themes, bright enough for the dark one.
  const trim = mixHex(config.accent_color, '#ffffff', 0.08);
  const ownBubbles = full && config.particles === 'bubbles';

  return (
    <DropletMotionContext.Provider value={motion}>
      <ClipToDom record={record} />
      <StudioEnvironment variant={config.material === 'cyber_mercury' ? 'chrome' : 'studio'} />
      <ambientLight intensity={0.3} />
      <hemisphereLight args={['#f5faff', '#51648a', 0.6]} />
      {/* Three-point studio light: crisp key, cool fill, and a back light that draws the edge. The
          fill stays high: a low one left a lone hotspot under the eye that read as a little mouth. */}
      <directionalLight position={[2.4, 5, 2.8]} intensity={1.35} />
      <directionalLight position={[-3.4, 2.1, 2.2]} intensity={0.5} color={config.core_glow_color} />
      <directionalLight position={[-1.6, 2.2, -3.2]} intensity={1.5} color={mixHex(config.accent_color, '#ffffff', 0.5)} />
      <group ref={root}>
        <mesh>
          <SharedGeometry geometry={geometry} />
          <BodyMaterial config={config} detail={detail} />
        </mesh>
        <RimLight config={config} geometry={geometry} />
        {config.material === 'plush_felt' && <FeltFuzz color={config.primary_color} geometry={geometry} detail={detail} />}
        {config.material === 'jelly_slime' && <JellyBubbles shape={config.shape} color={config.primary_color} detail={detail} />}
        {/* The luminous heart: a wide, soft pool low in the belly, well clear of the eyes. */}
        <mesh ref={core} position={[0, bottom + 0.34, 0]} renderOrder={1}>
          <planeGeometry args={[2.05, 0.98]} />
          <meshBasicMaterial
            map={getSoftGlowTexture()}
            color={coreColor}
            transparent
            opacity={coreStrength}
            blending={THREE.AdditiveBlending}
            depthTest={false}
            depthWrite={false}
          />
        </mesh>
        {config.shape === 'sui_dragon_chibi' && <DragonFeatures accentColor={config.accent_color} />}
        <DropletFace
          shape={config.shape}
          expression={config.resting_expression}
          status={status}
          accentColor={config.accent_color}
          gaze={record}
          celebrating={celebrating}
          compact={compact}
        />
        <DropletHeadgearMesh shape={config.shape} headgear={config.headgear} accentColor={config.accent_color} />
        <DropletEyewearMesh config={config} status={status} compact={compact} />
        {(celebrating || (full && config.particles === 'sparkles')) && (
          <SparkleParticles color={celebrating ? '#ffb92e' : config.accent_color} jumping={celebrating} count={full ? 9 : 5} />
        )}
        {orbit && <OrbitMiniDroplets active={orbit.delegating} colors={orbit.colors} compact={compact} />}
        {prop === 'scan' && <ScanRing shape={config.shape} compact={compact} />}
        {prop === 'swap' && <SwapArrows color={trim} compact={compact} />}
      </group>
      {/* Everything below floats outside the squashing, turning body, so it keeps its shape. */}
      <group scale={scale / 1.04}>
        {prop === 'ripple' && <RoutineRipple color={config.accent_color} bottom={bottom} compact={compact} />}
        {(prop === 'bubbles' || ownBubbles) && (
          <RisingBubbles color={config.accent_color} count={full ? 8 : 4} boost={compact ? 1.3 : 1} />
        )}
        {prop === 'thought' && (
          <Sticker at={[0.82, 0.76]} compact={compact}>
            <ThoughtPuffs color={trim} compact={compact} />
          </Sticker>
        )}
        {prop === 'chat' && (
          <Sticker at={[0.8, 0.82]} compact={compact}>
            <TypingBubble color={trim} />
          </Sticker>
        )}
        {prop === 'review' && (
          <Sticker at={[0.9, 0.7]} compact={compact}>
            <ReviewCard />
          </Sticker>
        )}
        {prop === 'alert' && !hideAlert && (
          <Sticker at={[0.86, 0.82]} compact={compact}>
            <NeedsYouBadge />
          </Sticker>
        )}
        {prop === 'hourglass' && (
          <Sticker at={[0.95, 0.6]} compact={compact}>
            <Hourglass />
          </Sticker>
        )}
        {prop === 'cursor' && (
          <Sticker at={[0.68, 0.1]} compact={compact}>
            <HumanCursor />
          </Sticker>
        )}
        {prop === 'heal' && (
          <>
            <HealPluses boost={compact ? 1.28 : 1} />
            <SweatDrop />
          </>
        )}
        {prop === 'squeeze' && <SqueezeChevrons shape={config.shape} color={mixHex(config.accent_color, '#0b2a6b', 0.12)} />}
        {prop === 'sleep' && <SleepZzz boost={compact ? 1.24 : 1} />}
      </group>
    </DropletMotionContext.Provider>
  );
}
