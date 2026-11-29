import { useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import type { AgentStatus, SuiDropletConfig } from '../../types/protocol';
import { mixHex } from '../../lib/utils';
import { DragonFeatures, DropletEyewearMesh, DropletHeadgearMesh } from './accessories';
import { getStudioEnvironment, subscribeStudioEnvironment } from './environment';
import { DropletFace } from './expressions';
import { eyeExpression, eyeStyle, isWorkingStatus } from './eyes';
import { getDropletGeometry, getFeltTexture, getSoftGlowTexture, type DropletDetail } from './geometry';
import { DropletMotionContext, STILL_TIME, useDropletMotion, useMotionClock } from './motion';
import {
  BubbleParticles,
  NeedsYouAlert,
  OrbitMiniDroplets,
  SleepZzz,
  SparkleParticles,
  SweatDrop,
} from './particles';
import { gazeAngles } from './pointer';
import { profileBounds } from './profiles';
import { SharedGeometry } from './SharedGeometry';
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
        emissiveIntensity={full ? 0.12 : 0.17}
        roughness={0.2}
        transmission={full ? 0.26 : 0}
        thickness={full ? 0.9 : 0}
        attenuationColor={config.primary_color}
        attenuationDistance={1.2}
        transparent
        opacity={full ? 0.97 : 0.98}
        clearcoat={1}
        clearcoatRoughness={0.07}
        sheen={0.3}
        sheenColor={config.core_glow_color}
        envMapIntensity={0.7}
      />
    );
  }
  if (config.material === 'plush_felt') {
    return (
      <meshPhysicalMaterial
        key="plush"
        color={config.primary_color}
        emissive={config.primary_color}
        emissiveIntensity={0.1}
        roughness={0.93}
        metalness={0}
        // Sheen gives the soft velvet rim; the speckle bump reads as woven fibre.
        sheen={0.85}
        sheenRoughness={0.5}
        sheenColor={mixHex(config.primary_color, '#ffffff', 0.62)}
        bumpMap={getFeltTexture()}
        bumpScale={full ? 1.5 : 0.6}
        envMapIntensity={0.3}
      />
    );
  }
  if (config.material === 'cyber_mercury') {
    return (
      <meshPhysicalMaterial
        key={`mercury-${detail}`}
        color={config.primary_color}
        emissive={config.primary_color}
        emissiveIntensity={0.13}
        metalness={0.74}
        roughness={full ? 0.14 : 0.2}
        clearcoat={1}
        clearcoatRoughness={0.04}
        iridescence={full ? 0.42 : 0.28}
        iridescenceIOR={1.55}
        envMapIntensity={1.3}
      />
    );
  }
  return (
    <meshPhysicalMaterial
      key={`glass-${detail}`}
      color={config.primary_color}
      emissive={config.primary_color}
      emissiveIntensity={full ? 0.12 : 0.18}
      roughness={full ? 0.06 : 0.1}
      metalness={0}
      transmission={full ? 0.46 : 0}
      thickness={full ? 1.3 : 0}
      ior={1.34}
      attenuationColor={config.primary_color}
      attenuationDistance={1.35}
      transparent
      opacity={full ? 0.97 : 0.96}
      clearcoat={1}
      clearcoatRoughness={0.03}
      envMapIntensity={0.95}
    />
  );
}

const RIM_VERTEX = `
  varying vec3 vNormalView;
  varying vec3 vViewPosition;
  void main() {
    vec4 viewPosition = modelViewMatrix * vec4(position, 1.0);
    vViewPosition = -viewPosition.xyz;
    vNormalView = normalize(normalMatrix * normal);
    gl_Position = projectionMatrix * viewPosition;
  }
`;

// What makes water read as water: edges deepen toward the shoulders, light pools along the lower
// crescent, and a hairline of brightness traces the whole silhouette.
const RIM_FRAGMENT = `
  uniform vec3 uColor;
  uniform vec3 uDeep;
  uniform float uStrength;
  uniform float uDepth;
  uniform float uPower;
  varying vec3 vNormalView;
  varying vec3 vViewPosition;
  void main() {
    vec3 normal = normalize(vNormalView);
    float edge = 1.0 - clamp(dot(normal, normalize(vViewPosition)), 0.0, 1.0);
    float pool = smoothstep(0.1, -0.8, normal.y);
    float deep = pow(edge, 1.45) * uDepth * (1.0 - 0.8 * pool);
    float light = pow(edge, uPower) * uStrength * (0.18 + 1.2 * pool) + pow(edge, 5.0) * uStrength * 0.55;
    float alpha = clamp(deep + light, 0.0, 1.0);
    gl_FragColor = vec4((uDeep * deep + uColor * light) / max(deep + light, 0.0001), alpha);
    #include <tonemapping_fragment>
    #include <colorspace_fragment>
  }
`;

const RIM: Record<SuiDropletConfig['material'], { strength: number; depth: number; power: number }> = {
  aqua_glass: { strength: 1.05, depth: 0.82, power: 2.2 },
  jelly_slime: { strength: 0.75, depth: 0.6, power: 2.4 },
  plush_felt: { strength: 0.4, depth: 0.3, power: 2.1 },
  cyber_mercury: { strength: 0.6, depth: 0.2, power: 3.1 },
};

function RimLight({ config, geometry }: { config: SuiDropletConfig; geometry: THREE.BufferGeometry }) {
  const shader = useMemo(() => {
    const { strength, depth, power } = RIM[config.material];
    return {
      uniforms: {
        uColor: { value: new THREE.Color(mixHex(config.core_glow_color, '#ffffff', 0.3)) },
        uDeep: { value: new THREE.Color(mixHex(config.accent_color, '#0b2a6b', 0.28)) },
        uStrength: { value: strength },
        uDepth: { value: depth },
        uPower: { value: power },
      },
      vertexShader: RIM_VERTEX,
      fragmentShader: RIM_FRAGMENT,
    };
  }, [config.material, config.core_glow_color, config.accent_color]);
  return (
    <mesh scale={1.004} renderOrder={2}>
      <SharedGeometry geometry={geometry} />
      <shaderMaterial key={`${config.material}-${config.core_glow_color}-${config.accent_color}`} args={[shader]} transparent depthWrite={false} />
    </mesh>
  );
}

const CORE_STRENGTH: Record<SuiDropletConfig['material'], number> = {
  aqua_glass: 0.42,
  jelly_slime: 0.26,
  plush_felt: 0.07,
  cyber_mercury: 0.2,
};

/** Attaches the shared studio lighting to this view's private scene, recovering on WebGL context restore. */
function StudioEnvironment() {
  const gl = useThree((state) => state.gl);
  const scene = useThree((state) => state.scene);
  useLayoutEffect(() => {
    const attach = () => {
      const environment = getStudioEnvironment(gl);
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


/** A quiet water ripple beneath a droplet on its routine rounds. */
function RoutineRipple({ color }: { color: string }) {
  const clock = useMotionClock();
  const group = useRef<THREE.Group>(null);
  useFrame((state) => {
    const time = clock(state.clock.elapsedTime);
    group.current?.children.forEach((child, index) => {
      const phase = (time * 0.42 + index / 2) % 1;
      child.scale.setScalar(0.62 + phase * 0.5);
      const material = (child as THREE.Mesh).material as THREE.MeshBasicMaterial;
      material.opacity = (1 - phase) * 0.5;
    });
  });
  return (
    <group ref={group} position={[0, -1.02, 0]} rotation={[Math.PI / 2 - 0.42, 0, 0]}>
      {[0, 1].map((index) => (
        <mesh key={index}>
          <torusGeometry args={[0.98, 0.011, 8, 72]} />
          <meshBasicMaterial color={color} transparent opacity={0.3} depthWrite={false} />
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
    ring.current.rotation.y = clock(state.clock.elapsedTime) * 2.4;
    ring.current.rotation.x = Math.PI / 2.7;
  });
  return (
    <group>
      <mesh ref={ring}>
        <torusGeometry args={[1.1, 0.012, 8, 80]} />
        <meshBasicMaterial color="#ff9f68" transparent opacity={0.8} />
      </mesh>
      <mesh rotation={[Math.PI / 2.7, 0.8, 0]}>
        <torusGeometry args={[1.02, 0.008, 8, 80]} />
        <meshBasicMaterial color={accentColor} transparent opacity={0.55} />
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
    <group ref={group} position={[0.86, 0.56, 0.42]} scale={0.7}>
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
      child.position.x = 1.02 + index * 0.13;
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
}: DropletSceneProps) {
  const root = useRef<THREE.Group>(null);
  const core = useRef<THREE.Mesh>(null);
  const spring = useRef({ value: 0, velocity: 0 });
  const geometry = getDropletGeometry(config.shape, detail);
  const motion = useMemo(() => ({ reduced: reducedMotion, detail }), [reducedMotion, detail]);
  const look = eyeExpression(config.resting_expression, status, celebrating);
  const asleep = eyeStyle(config.resting_expression, status, celebrating).kind === 'sleep';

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
    // Sleep and calm both breathe slowly and deeply.
    const frequency = asleep ? 0.85 : active ? 3.2 : 1.45;
    const amplitude = (asleep ? 0.02 : active ? 0.028 : 0.017) * jelly * (hovered ? 1.3 : 1);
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

    const squishX = 1 + breath * amplitude + poke.value * 0.09;
    const squishY = 1 - breath * amplitude * 0.8 - poke.value * 0.11;
    const squishZ = 1 + breath * amplitude * 0.6 + poke.value * 0.06;
    const hopping = !reducedMotion && (status === 'NEEDS_REVIEW' || status === 'NEEDS_YOU' || celebrating);
    const jump = hopping ? Math.abs(Math.sin(time * (celebrating ? 6.2 : 4.4))) * (celebrating ? 0.1 : 0.06) : 0;
    const proudBounce = !reducedMotion && look === 'proud' ? Math.max(0, Math.sin(time * 2.2)) ** 2 * 0.045 : 0;
    const sleepyDrop = status === 'PAUSED' ? -0.05 : status === 'RATE_LIMIT_WAITING' ? -0.04 : 0;
    const compactScale = status === 'COMPACTING' ? 0.9 + Math.sin(time * 3.2) * 0.02 : 1;
    const takeoverStep = status === 'HUMAN_TAKEOVER' ? 0.14 : 0;
    const healingShake = !reducedMotion && status === 'SELF_HEALING' ? Math.sin(time * 26) * 0.01 : 0;
    const bob = reducedMotion ? 0 : Math.sin(time * (active ? 2.1 : 1.1)) * 0.022;

    root.current.scale.set(squishX * scale * compactScale, squishY * scale * compactScale, squishZ * scale * compactScale);
    root.current.position.x = healingShake + takeoverStep;
    root.current.position.y = -0.02 + bob + jump + proudBounce + sleepyDrop;

    const following = !reducedMotion && !asleep;
    const gaze = following ? gazeAngles(record.gaze) : { yaw: 0, pitch: 0 };
    // The studio preview shows off both sides by swaying, without ever turning its face away.
    const idleSway = reducedMotion ? 0 : spin ? Math.sin(time * 0.62) * 0.17 : Math.sin(time * 0.42) * 0.03;
    // Swaying and chasing the cursor at once would turn an eye round the side.
    const follow = spin ? 0.4 : 1;
    // Frame-rate independent smoothing, so tracking feels the same at 28 and 90 fps.
    const ease = reducedMotion ? 1 : 1 - Math.exp(-Math.min(delta, 0.1) * 7);
    root.current.rotation.y += (gaze.yaw * follow + idleSway - root.current.rotation.y) * ease;
    root.current.rotation.x += (gaze.pitch * follow - root.current.rotation.x) * ease;
    const tilt = look === 'curious' ? -0.13 : status === 'WAITING_TEAMMATE' ? 0.1 : 0;
    root.current.rotation.z += (tilt - root.current.rotation.z) * ease;

    if (core.current) {
      const thinking = isWorkingStatus(status) || status === 'COMPACTING';
      const pulse = reducedMotion ? 0 : thinking ? 0.16 : 0.05;
      core.current.scale.setScalar(1 + Math.sin(time * (status === 'SELF_HEALING' ? 8 : thinking ? 2.8 : 1.4)) * pulse);
    }
  });

  const full = detail === 'full';
  const working = isWorkingStatus(status);
  const delegating = (orbitColors?.length ?? 0) > 0 || status === 'WAITING_FOR_CHILDREN';
  const showOrbiters = config.particles === 'orbit_drops' || delegating || working;
  const orbit = orbitColors?.length
    ? orbitColors
    : [config.accent_color, config.core_glow_color, mixHex(config.primary_color, '#ffffff', 0.35)];
  const healing = status === 'SELF_HEALING';
  const coreColor = healing ? '#ffb45f' : config.core_glow_color;
  const coreStrength = CORE_STRENGTH[config.material] * (working || healing ? 1.35 : 1);

  return (
    <DropletMotionContext.Provider value={motion}>
      <ClipToDom record={record} />
      <StudioEnvironment />
      <ambientLight intensity={0.3} />
      <hemisphereLight args={['#f5faff', '#51648a', 0.6]} />
      {/* Three-point studio light: crisp key, cool fill, and a back light that draws the edge. */}
      <directionalLight position={[2.4, 5, 2.8]} intensity={1.35} />
      <directionalLight position={[-3.4, 0.2, 2.2]} intensity={0.5} color={config.core_glow_color} />
      <directionalLight position={[-1.6, 2.2, -3.2]} intensity={1.5} color={mixHex(config.accent_color, '#ffffff', 0.5)} />
      <group ref={root}>
        <mesh>
          <SharedGeometry geometry={geometry} />
          <BodyMaterial config={config} detail={detail} />
        </mesh>
        <RimLight config={config} geometry={geometry} />
        {/* The luminous heart: a wide, soft pool low in the belly, well clear of the eyes. */}
        <mesh ref={core} position={[0, profileBounds(config.shape).bottom + 0.34, 0]} renderOrder={1}>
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
        />
        <DropletHeadgearMesh shape={config.shape} headgear={config.headgear} accentColor={config.accent_color} />
        <DropletEyewearMesh config={config} status={status} />
        {full && config.particles === 'bubbles' && <BubbleParticles color={config.core_glow_color} count={7} />}
        {(celebrating || (full && config.particles === 'sparkles')) && (
          <SparkleParticles color={celebrating ? '#ffd76a' : config.accent_color} jumping={celebrating} count={full ? 9 : 5} />
        )}
        {showOrbiters && <OrbitMiniDroplets active={delegating || working} colors={orbit} />}
        {status === 'ROUTINE_CHECKING' && <RoutineRipple color={config.accent_color} />}
        {status === 'FAILOVER_SWITCHING' && <FailoverRing accentColor={config.accent_color} />}
        {status === 'RATE_LIMIT_WAITING' && <Hourglass color={config.core_glow_color} />}
        {status === 'WAITING_TEAMMATE' && <TeammateLink color={config.accent_color} />}
        {healing && <SweatDrop />}
        {status === 'NEEDS_YOU' && !hideAlert && <NeedsYouAlert />}
      </group>
      {/* Outside the squashing body so the sleepy letters keep their shape as they float away. */}
      {status === 'PAUSED' && <SleepZzz />}
    </DropletMotionContext.Provider>
  );
}
