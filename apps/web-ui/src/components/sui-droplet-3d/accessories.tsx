/**
 * Optional, opt-in props: a droplet wears nothing unless its owner picks something in the Studio.
 * Every material is `transparent` so glass bodies never refract a ghost copy of a prop.
 */
import * as THREE from 'three';
import type { AgentStatus, DropletHeadgear, DropletShape, SuiDropletConfig } from '../../types/protocol';
import { eyeStyle } from './eyes';
import { getEyePlacement, getMiniDropGeometry } from './geometry';
import { SHAPE_SPECS, profileBounds, radiusAt } from './profiles';
import { SharedGeometry } from './SharedGeometry';

export function DropletHeadgearMesh({ shape, headgear, accentColor }: { shape: DropletShape; headgear: DropletHeadgear; accentColor: string }) {
  if (headgear === 'none') return null;
  const { top } = profileBounds(shape);
  const spec = SHAPE_SPECS[shape];

  if (headgear === 'lotus_leaf') {
    return (
      <group position={[0.04, top - 0.04, 0]} rotation={[0.1, 0, -0.16]}>
        <mesh scale={[0.46, 0.05, 0.34]}>
          <sphereGeometry args={[1, 40, 16]} />
          <meshPhysicalMaterial transparent color="#4fc084" roughness={0.55} clearcoat={0.4} />
        </mesh>
        <mesh position={[0, 0.052, 0.02]} rotation={[0, 0, Math.PI / 2]}>
          <capsuleGeometry args={[0.008, 0.62, 4, 8]} />
          <meshStandardMaterial transparent color="#2f9a63" roughness={0.65} />
        </mesh>
      </group>
    );
  }

  if (headgear === 'dev_headphones') {
    const earY = spec.faceY + 0.24;
    const reach = radiusAt(shape, earY) + 0.045;
    // The band is a half ring stretched to clear the crown.
    const rise = (top + 0.05 - earY) / reach;
    return (
      <group position={[0, earY, 0]}>
        <mesh scale={[1, rise, 1]}>
          <torusGeometry args={[reach, 0.034, 12, 64, Math.PI]} />
          <meshPhysicalMaterial transparent color="#1f2937" roughness={0.32} clearcoat={0.8} />
        </mesh>
        {[-1, 1].map((side) => (
          <group key={side} position={[side * reach, 0, 0]}>
            <mesh scale={[0.1, 0.21, 0.19]}>
              <sphereGeometry args={[1, 28, 18]} />
              <meshPhysicalMaterial transparent color="#111827" roughness={0.28} clearcoat={1} />
            </mesh>
            <mesh position={[side * 0.075, 0, 0]} scale={[0.04, 0.11, 0.1]}>
              <sphereGeometry args={[1, 20, 12]} />
              <meshStandardMaterial transparent color={accentColor} emissive={accentColor} emissiveIntensity={0.3} roughness={0.35} />
            </mesh>
          </group>
        ))}
      </group>
    );
  }

  if (headgear === 'builder_helmet') {
    const brimY = top - 0.46;
    const radius = radiusAt(shape, brimY) + 0.06;
    return (
      <group position={[0, brimY, 0]}>
        <mesh scale={[1, Math.max(0.8, 0.56 / radius), 0.98]}>
          <sphereGeometry args={[radius, 48, 20, 0, Math.PI * 2, 0, Math.PI / 2]} />
          <meshPhysicalMaterial transparent color="#ffca3a" roughness={0.3} clearcoat={1} />
        </mesh>
        <mesh rotation={[Math.PI / 2, 0, 0]}>
          <torusGeometry args={[radius + 0.015, 0.032, 12, 64]} />
          <meshPhysicalMaterial transparent color="#f2a900" roughness={0.34} clearcoat={1} />
        </mesh>
      </group>
    );
  }

  if (headgear === 'ice_crown') {
    const bandY = top - 0.3;
    const radius = radiusAt(shape, bandY) + 0.025;
    return (
      <group position={[0, bandY, 0]} rotation={[0.06, 0, -0.08]}>
        <mesh rotation={[Math.PI / 2, 0, 0]}>
          <torusGeometry args={[radius, 0.03, 12, 64]} />
          <meshPhysicalMaterial transparent color="#cdf2ff" roughness={0.08} metalness={0.2} clearcoat={1} />
        </mesh>
        {[-0.9, -0.45, 0, 0.45, 0.9].map((angle, index) => (
          <mesh key={angle} position={[Math.sin(angle) * radius, index === 2 ? 0.15 : 0.11, Math.cos(angle) * radius]}>
            <coneGeometry args={[0.045, index === 2 ? 0.28 : 0.19, 5]} />
            <meshPhysicalMaterial color="#e6faff" roughness={0.06} metalness={0.25} clearcoat={1} transparent opacity={0.92} />
          </mesh>
        ))}
      </group>
    );
  }

  // The antenna leans to one side: standing straight, its bulb was cut off by the avatar slot.
  return (
    <group position={[0.03, top - 0.12, 0]} rotation={[0, 0, -0.88]}>
      <mesh position={[0, 0.11, 0]}>
        <capsuleGeometry args={[0.018, 0.18, 4, 10]} />
        <meshStandardMaterial transparent color="#64748b" metalness={0.55} roughness={0.28} />
      </mesh>
      <mesh position={[0, 0.25, 0]}>
        <sphereGeometry args={[0.072, 24, 16]} />
        <meshPhysicalMaterial transparent color={accentColor} emissive={accentColor} emissiveIntensity={0.7} roughness={0.14} clearcoat={1} />
      </mesh>
    </group>
  );
}

export function DropletEyewearMesh({ config, status, compact = false }: { config: SuiDropletConfig; status: AgentStatus; compact?: boolean }) {
  const { shape, eyewear, accent_color: accent } = config;
  if (eyewear === 'none') return null;
  const spec = SHAPE_SPECS[shape];
  const style = eyeStyle(config.resting_expression, status, false, compact);
  const eyes = [getEyePlacement(shape, style, -1), getEyePlacement(shape, style, 1)];
  const height = spec.faceY + style.raise;
  const front = Math.max(eyes[0].patch.center.z, eyes[1].patch.center.z) + 0.13;
  const spread = style.spacing * spec.faceScale;

  if (eyewear === 'nerd_glasses') {
    // Thin round frames that sit around the eyes, never across them.
    const lens = Math.min(spread - 0.035, Math.max(style.width, style.height) * 0.68 + 0.04);
    return (
      <group position={[0, height, front]}>
        {[-1, 1].map((side) => (
          <mesh key={side} position={[side * spread, 0, 0]}>
            <torusGeometry args={[lens, 0.014, 10, 48]} />
            <meshPhysicalMaterial transparent color="#334155" roughness={0.24} metalness={0.5} />
          </mesh>
        ))}
        <mesh rotation={[0, 0, Math.PI / 2]}>
          <capsuleGeometry args={[0.012, Math.max(0.02, (spread - lens) * 2), 4, 8]} />
          <meshPhysicalMaterial transparent color="#334155" roughness={0.24} metalness={0.5} />
        </mesh>
      </group>
    );
  }

  // Shades and visors are curved bands that wrap the face at eye height.
  const wrap = Math.hypot(spread, front);
  const sweep = eyewear === 'pixel_shades' ? 1.14 : 1.42;
  // Opaque shades hide the eyes completely: a sliver of eye under the rim looked like a glitch.
  const shadeHeight = Math.max(0.2, Math.max(eyes[0].patch.center.y, eyes[1].patch.center.y) - height + style.height * spec.faceScale * 1.24);
  return (
    <group position={[0, height, 0]}>
      <mesh renderOrder={7}>
        <cylinderGeometry args={[wrap, wrap, eyewear === 'pixel_shades' ? shadeHeight : 0.25, 48, 1, true, -sweep / 2, sweep]} />
        <meshPhysicalMaterial
          color={eyewear === 'pixel_shades' ? '#0b1220' : accent}
          emissive={eyewear === 'pixel_shades' ? '#000000' : accent}
          emissiveIntensity={0.22}
          roughness={0.08}
          metalness={0.3}
          clearcoat={1}
          transparent
          opacity={eyewear === 'pixel_shades' ? 0.97 : 0.36}
          side={THREE.DoubleSide}
          depthWrite={false}
        />
      </mesh>
      <mesh position={[0, eyewear === 'pixel_shades' ? shadeHeight / 2 : 0.125, 0]} renderOrder={8}>
        <cylinderGeometry args={[wrap + 0.004, wrap + 0.004, 0.018, 48, 1, true, -sweep / 2, sweep]} />
        <meshBasicMaterial transparent color={eyewear === 'pixel_shades' ? '#7dd3fc' : '#ecfeff'} side={THREE.DoubleSide} />
      </mesh>
    </group>
  );
}

/** The chibi dragon keeps only its little horns and tail; its face is the same pair of eyes. */
export function DragonFeatures({ accentColor }: { accentColor: string }) {
  const { top } = profileBounds('sui_dragon_chibi');
  return (
    <group>
      {[-1, 1].map((side) => (
        <mesh key={side} position={[side * 0.43, top - 0.17, 0]} rotation={[0, 0, side * -0.54]}>
          <capsuleGeometry args={[0.078, 0.22, 8, 18]} />
          <meshPhysicalMaterial transparent color={accentColor} roughness={0.24} clearcoat={1} />
        </mesh>
      ))}
      <mesh position={[0.92, -0.5, -0.22]} rotation={[0, 0, -1.02]} scale={1.9}>
        <SharedGeometry geometry={getMiniDropGeometry()} />
        <meshPhysicalMaterial transparent color={accentColor} roughness={0.24} clearcoat={1} />
      </mesh>
    </group>
  );
}
