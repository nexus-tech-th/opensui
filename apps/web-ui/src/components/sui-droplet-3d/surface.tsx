/**
 * What sits on the body to make each material unmistakable: the fresnel rim and water catchlight,
 * the plush felt's fuzzy halo, and the little air bubbles suspended in jelly.
 */
import { useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import * as THREE from 'three';
import type { DropletShape, SuiDropletConfig } from '../../types/protocol';
import { mixHex } from '../../lib/utils';
import { getBubbleTexture, surfacePatch, type DropletDetail } from './geometry';
import { useMotionClock } from './motion';
import { SHAPE_SPECS, profileBounds, radiusAt } from './profiles';
import { SharedGeometry } from './SharedGeometry';

const SURFACE_VERTEX = `
  uniform float uOffset;
  varying vec3 vObject;
  varying vec3 vNormalView;
  varying vec3 vViewPosition;
  void main() {
    vObject = position;
    vec4 viewPosition = modelViewMatrix * vec4(position + normal * uOffset, 1.0);
    vViewPosition = -viewPosition.xyz;
    vNormalView = normalize(normalMatrix * normal);
    gl_Position = projectionMatrix * viewPosition;
  }
`;

// What makes water read as water: edges deepen toward the shoulders, light pools along the lower
// crescent, a hairline of brightness traces the silhouette, and one curved catchlight sits high
// on the left, far from the face.
const RIM_FRAGMENT = `
  uniform vec3 uColor;
  uniform vec3 uDeep;
  uniform float uStrength;
  uniform float uDepth;
  uniform float uPower;
  uniform float uGlint;
  uniform float uGlintSoft;
  varying vec3 vNormalView;
  varying vec3 vViewPosition;
  void main() {
    vec3 normal = normalize(vNormalView);
    float edge = 1.0 - clamp(dot(normal, normalize(vViewPosition)), 0.0, 1.0);
    float pool = smoothstep(0.1, -0.8, normal.y);
    float deep = pow(edge, 1.45) * uDepth * (1.0 - 0.8 * pool);
    float light = pow(edge, uPower) * uStrength * (0.18 + 1.2 * pool) + pow(edge, 5.0) * uStrength * 0.55;
    float alpha = clamp(deep + light, 0.0, 1.0);
    vec3 colour = (uDeep * deep + uColor * light) / max(deep + light, 0.0001);
    float outer = smoothstep(0.945 - uGlintSoft, 0.962 + uGlintSoft, dot(normal, normalize(vec3(-0.5, 0.44, 0.745))));
    float inner = smoothstep(0.935 - uGlintSoft, 0.972 + uGlintSoft, dot(normal, normalize(vec3(-0.36, 0.33, 0.87))));
    float glint = clamp(outer - inner, 0.0, 1.0) * uGlint;
    // The catchlight stays clean white even over the deep shoulder colour.
    colour = mix(colour, vec3(1.15), smoothstep(0.0, 0.3, glint));
    gl_FragColor = vec4(colour, clamp(alpha + glint, 0.0, 1.0));
    #include <tonemapping_fragment>
    #include <colorspace_fragment>
  }
`;

interface RimSpec {
  strength: number;
  depth: number;
  power: number;
  glint: number;
  glintSoft: number;
}

const RIM: Record<SuiDropletConfig['material'], RimSpec> = {
  // Clear water: deep shoulders and a crisp crescent of light.
  aqua_glass: { strength: 1.15, depth: 0.86, power: 2.2, glint: 0.78, glintSoft: 0.006 },
  // Gummy: the edge glows from within instead of deepening, and the gloss is broad and soft.
  jelly_slime: { strength: 1.05, depth: 0.42, power: 1.7, glint: 0.5, glintSoft: 0.03 },
  plush_felt: { strength: 0.32, depth: 0.22, power: 2.1, glint: 0, glintSoft: 0.01 },
  cyber_mercury: { strength: 0.7, depth: 0.12, power: 3.4, glint: 0.7, glintSoft: 0 },
};

export function RimLight({ config, geometry }: { config: SuiDropletConfig; geometry: THREE.BufferGeometry }) {
  const shader = useMemo(() => {
    const { strength, depth, power, glint, glintSoft } = RIM[config.material];
    const jelly = config.material === 'jelly_slime';
    return {
      uniforms: {
        uOffset: { value: 0 },
        uColor: { value: new THREE.Color(mixHex(config.core_glow_color, '#ffffff', 0.3)) },
        uDeep: {
          value: new THREE.Color(
            jelly ? mixHex(config.primary_color, '#ffffff', 0.28) : mixHex(config.accent_color, '#0b2a6b', 0.28),
          ),
        },
        uStrength: { value: strength },
        uDepth: { value: depth },
        uPower: { value: power },
        uGlint: { value: glint },
        uGlintSoft: { value: glintSoft },
      },
      vertexShader: SURFACE_VERTEX,
      fragmentShader: RIM_FRAGMENT,
    };
  }, [config.material, config.primary_color, config.core_glow_color, config.accent_color]);
  return (
    <mesh scale={1.004} renderOrder={2}>
      <SharedGeometry geometry={geometry} />
      <shaderMaterial
        key={`${config.material}-${config.primary_color}-${config.core_glow_color}-${config.accent_color}`}
        args={[shader]}
        transparent
        depthWrite={false}
      />
    </mesh>
  );
}

const FUZZ_FRAGMENT = `
  uniform vec3 uColor;
  uniform float uFrequency;
  uniform float uCut;
  uniform float uAlpha;
  varying vec3 vObject;
  varying vec3 vNormalView;
  varying vec3 vViewPosition;
  float hash(vec3 p) {
    p = fract(p * 0.3183099 + vec3(0.11, 0.23, 0.37));
    p *= 17.0;
    return fract(p.x * p.y * p.z * (p.x + p.y + p.z));
  }
  float noise(vec3 x) {
    vec3 i = floor(x);
    vec3 f = fract(x);
    f = f * f * (3.0 - 2.0 * f);
    return mix(
      mix(mix(hash(i), hash(i + vec3(1, 0, 0)), f.x), mix(hash(i + vec3(0, 1, 0)), hash(i + vec3(1, 1, 0)), f.x), f.y),
      mix(mix(hash(i + vec3(0, 0, 1)), hash(i + vec3(1, 0, 1)), f.x), mix(hash(i + vec3(0, 1, 1)), hash(i + vec3(1, 1, 1)), f.x), f.y),
      f.z);
  }
  void main() {
    vec3 normal = normalize(vNormalView);
    float edge = 1.0 - clamp(dot(normal, normalize(vViewPosition)), 0.0, 1.0);
    float strand = smoothstep(uCut, uCut + 0.3, noise(vObject * uFrequency));
    // Fibres show only toward the silhouette, so the face stays clean.
    float alpha = strand * smoothstep(0.3, 0.78, edge) * uAlpha;
    if (alpha < 0.02) discard;
    gl_FragColor = vec4(uColor * (0.9 + 0.24 * normal.y), alpha);
    #include <tonemapping_fragment>
    #include <colorspace_fragment>
  }
`;

/** Each shell: how far it stands off the body, how sparse its fibres are, and how solid. */
const FUZZ_SHELLS: Record<DropletDetail, { frequency: number; shells: Array<[offset: number, cut: number, alpha: number]> }> = {
  lite: { frequency: 16, shells: [[0.024, 0.24, 0.95], [0.054, 0.42, 0.66]] },
  full: { frequency: 25, shells: [[0.016, 0.2, 0.95], [0.03, 0.32, 0.82], [0.046, 0.42, 0.62], [0.064, 0.52, 0.42]] },
};

/** Soft pile standing off the surface, which gives plush felt its fuzzy, huggable edge. */
export function FeltFuzz({ color, geometry, detail }: { color: string; geometry: THREE.BufferGeometry; detail: DropletDetail }) {
  const shaders = useMemo(
    () =>
      FUZZ_SHELLS[detail].shells.map(([offset, cut, alpha]) => ({
        uniforms: {
          uOffset: { value: offset },
          uColor: { value: new THREE.Color(mixHex(color, '#ffffff', 0.34)) },
          uFrequency: { value: FUZZ_SHELLS[detail].frequency },
          uCut: { value: cut },
          uAlpha: { value: alpha },
        },
        vertexShader: SURFACE_VERTEX,
        fragmentShader: FUZZ_FRAGMENT,
      })),
    [color, detail],
  );
  return (
    <>
      {shaders.map((shader, index) => (
        <mesh key={`${color}-${detail}-${index}`} renderOrder={3}>
          <SharedGeometry geometry={geometry} />
          <shaderMaterial args={[shader]} transparent depthWrite={false} />
        </mesh>
      ))}
    </>
  );
}

/**
 * [fraction of the body's half width, height from the face line, radius]. Nothing sits under the
 * middle of the face, where a lone bubble could read as a mouth.
 */
const SUSPENDED: ReadonlyArray<readonly [number, number, number]> = [
  [0.68, -0.27, 0.135],
  [-0.7, -0.2, 0.1],
  [0.3, 0.43, 0.088],
  [0.74, 0.12, 0.066],
  [-0.4, 0.5, 0.056],
  [-0.66, -0.42, 0.052],
  [0.56, -0.49, 0.044],
];

/** Air caught inside the gummy: the quickest way to tell jelly from glass. */
export function JellyBubbles({ shape, color, detail }: { shape: DropletShape; color: string; detail: DropletDetail }) {
  const group = useRef<THREE.Group>(null);
  const clock = useMotionClock();
  const bubbles = useMemo(() => {
    const { top, bottom } = profileBounds(shape);
    const faceY = SHAPE_SPECS[shape].faceY;
    return SUSPENDED.slice(0, detail === 'full' ? SUSPENDED.length : 4).map(([across, up, radius]) => {
      const y = Math.min(top - 0.34, Math.max(bottom + 0.16, faceY + up));
      return { patch: surfacePatch(shape, across * radiusAt(shape, y), y, 0.08), radius: radius * (detail === 'full' ? 1 : 1.2) };
    });
  }, [shape, detail]);
  const tint = mixHex(color, '#ffffff', 0.86);

  useFrame((state) => {
    const children = group.current?.children;
    if (!children) return;
    const time = clock(state.clock.elapsedTime);
    for (let index = 0; index < children.length; index += 1) {
      children[index].children[0].position.y = Math.sin(time * 1.15 + index * 1.7) * 0.022;
    }
  });

  return (
    <group ref={group}>
      {bubbles.map(({ patch, radius }, index) => (
        <group key={index} position={patch.center} quaternion={patch.quaternion}>
          <group>
            <mesh position={[0, 0, 0.03]} scale={radius} renderOrder={3}>
              <planeGeometry args={[2.3, 2.3]} />
              <meshBasicMaterial map={getBubbleTexture()} color={tint} transparent depthWrite={false} toneMapped={false} />
            </mesh>
            <mesh position={[-radius * 0.32, radius * 0.34, 0.034]} renderOrder={3}>
              <circleGeometry args={[radius * 0.2, 12]} />
              <meshBasicMaterial color="#ffffff" transparent opacity={0.95} depthWrite={false} />
            </mesh>
          </group>
        </group>
      ))}
    </group>
  );
}
