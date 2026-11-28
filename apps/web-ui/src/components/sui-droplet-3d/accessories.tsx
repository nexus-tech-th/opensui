import type { DropletEyewear, DropletHeadgear, DropletShape } from '../../types/protocol';
import { DRAGON_MUZZLE, dragonMuzzleZ, frontSurfaceZ } from './geometry';

export function DropletHeadgearMesh({ headgear, accentColor }: { headgear: DropletHeadgear; accentColor: string }) {
  if (headgear === 'none') return null;

  if (headgear === 'lotus_leaf') {
    return (
      <group position={[0, 1.04, 0]} rotation={[0.08, 0, -0.12]}>
        <mesh scale={[0.6, 0.09, 0.42]} position={[0, 0, 0]}>
          <sphereGeometry args={[1, 28, 12]} />
          <meshStandardMaterial color="#62c786" roughness={0.72} />
        </mesh>
        <mesh position={[0, 0.047, 0.03]} rotation={[Math.PI / 2, 0, Math.PI / 2]}>
          <cylinderGeometry args={[0.012, 0.018, 0.82, 8]} />
          <meshStandardMaterial color="#3aa865" roughness={0.7} />
        </mesh>
        <mesh position={[0.18, 0.072, 0.12]} scale={[0.055, 0.018, 0.055]}>
          <sphereGeometry args={[1, 12, 8]} />
          <meshStandardMaterial color="#bdf7ff" roughness={0.1} transparent opacity={0.84} />
        </mesh>
      </group>
    );
  }

  if (headgear === 'dev_headphones') {
    return (
      <group position={[0, 0.34, 0]}>
        <mesh position={[0, 0.25, 0]}>
          <torusGeometry args={[0.55, 0.045, 10, 36, Math.PI]} />
          <meshStandardMaterial color="#334155" roughness={0.34} metalness={0.15} />
        </mesh>
        {[-0.57, 0.57].map((x) => (
          <group key={x} position={[x, 0.05, 0]}>
            <mesh scale={[0.13, 0.22, 0.18]}>
              <sphereGeometry args={[1, 18, 12]} />
              <meshStandardMaterial color="#263449" roughness={0.36} />
            </mesh>
            <mesh position={[x < 0 ? -0.035 : 0.035, 0, 0]} scale={[0.07, 0.15, 0.13]}>
              <sphereGeometry args={[1, 16, 10]} />
              <meshStandardMaterial color={accentColor} roughness={0.42} />
            </mesh>
          </group>
        ))}
      </group>
    );
  }

  if (headgear === 'builder_helmet') {
    return (
      <group position={[0, 0.9, 0]}>
        <mesh position={[0, -0.02, 0]}>
          <sphereGeometry args={[0.55, 32, 16, 0, Math.PI * 2, 0, Math.PI / 2]} />
          <meshStandardMaterial color="#ffd166" roughness={0.46} />
        </mesh>
        <mesh position={[0, -0.03, 0]} scale={[0.67, 0.055, 0.58]}>
          <sphereGeometry args={[1, 28, 8]} />
          <meshStandardMaterial color="#f4b942" roughness={0.5} />
        </mesh>
        <mesh position={[0, 0.2, 0.02]} rotation={[Math.PI / 2, 0, 0]}>
          <cylinderGeometry args={[0.035, 0.035, 0.64, 10]} />
          <meshStandardMaterial color="#fff0ad" roughness={0.42} />
        </mesh>
      </group>
    );
  }

  if (headgear === 'ice_crown') {
    return (
      <group position={[0, 1.03, 0]}>
        <mesh position={[0, -0.06, 0]} rotation={[Math.PI / 2, 0, 0]}>
          <cylinderGeometry args={[0.38, 0.43, 0.11, 24]} />
          <meshStandardMaterial color="#b7ecff" roughness={0.16} metalness={0.12} transparent opacity={0.9} />
        </mesh>
        {[-0.28, -0.14, 0, 0.14, 0.28].map((x, index) => (
          <mesh key={x} position={[x, 0.08 + (index === 2 ? 0.08 : 0), 0]} rotation={[0, 0, x * -0.42]}>
            <coneGeometry args={[0.075, index === 2 ? 0.34 : 0.24, 4]} />
            <meshStandardMaterial color={index === 2 ? '#e5fbff' : '#a8e9ff'} roughness={0.12} transparent opacity={0.92} />
          </mesh>
        ))}
      </group>
    );
  }

  return (
    <group position={[0, 1.02, 0]}>
      <mesh position={[0, 0.14, 0]}>
        <cylinderGeometry args={[0.022, 0.032, 0.34, 10]} />
        <meshStandardMaterial color="#6b7d95" metalness={0.35} roughness={0.3} />
      </mesh>
      <mesh position={[0, 0.34, 0]}>
        <sphereGeometry args={[0.095, 16, 12]} />
        <meshStandardMaterial color={accentColor} emissive={accentColor} emissiveIntensity={0.75} roughness={0.2} />
      </mesh>
      <mesh position={[0, 0.34, 0]} rotation={[Math.PI / 2, 0, 0]}>
        <torusGeometry args={[0.15, 0.012, 8, 24]} />
        <meshStandardMaterial color="#c7d7e8" metalness={0.45} roughness={0.22} />
      </mesh>
    </group>
  );
}

export function DropletEyewearMesh({ shape, eyewear, accentColor }: { shape: DropletShape; eyewear: DropletEyewear; accentColor: string }) {
  if (eyewear === 'none') return null;
  // Just in front of the eyes, which themselves rest on the body.
  const depth = Math.max(frontSurfaceZ(shape, 0.28, 0.23), frontSurfaceZ(shape, 0, 0.25) - 0.04) + 0.09;

  if (eyewear === 'nerd_glasses') {
    return (
      <group position={[0, 0.24, depth]}>
        {[-0.28, 0.28].map((x) => (
          <mesh key={x} position={[x, 0, 0]}>
            <torusGeometry args={[0.17, 0.018, 8, 28]} />
            <meshStandardMaterial color="#243044" roughness={0.28} metalness={0.16} />
          </mesh>
        ))}
        <mesh position={[0, 0.01, 0]}>
          <boxGeometry args={[0.19, 0.025, 0.025]} />
          <meshStandardMaterial color="#243044" roughness={0.28} metalness={0.16} />
        </mesh>
      </group>
    );
  }

  if (eyewear === 'pixel_shades') {
    return (
      <group position={[0, 0.25, depth]}>
        {[-0.25, 0.25].map((x) => (
          <group key={x} position={[x, 0, 0]}>
            <mesh>
              <boxGeometry args={[0.29, 0.16, 0.045]} />
              <meshStandardMaterial color="#111827" roughness={0.22} />
            </mesh>
            <mesh position={[-0.045, 0.035, 0.026]}>
              <boxGeometry args={[0.07, 0.032, 0.01]} />
              <meshBasicMaterial color="#8be9ff" />
            </mesh>
          </group>
        ))}
        <mesh position={[0, 0.02, 0]}>
          <boxGeometry args={[0.18, 0.045, 0.04]} />
          <meshStandardMaterial color="#111827" roughness={0.22} />
        </mesh>
      </group>
    );
  }

  return (
    <group position={[0, 0.25, depth + 0.01]}>
      <mesh scale={[1, 0.58, 0.28]}>
        <boxGeometry args={[0.74, 0.28, 0.12]} />
        <meshPhysicalMaterial
          color={accentColor}
          emissive={accentColor}
          emissiveIntensity={0.28}
          roughness={0.12}
          metalness={0.35}
          transparent
          opacity={0.72}
        />
      </mesh>
      <mesh position={[0, 0.028, 0.04]}>
        <boxGeometry args={[0.58, 0.018, 0.012]} />
        <meshBasicMaterial color="#e9feff" />
      </mesh>
    </group>
  );
}

export function DragonFeatures({ accentColor }: { accentColor: string }) {
  const muzzle = dragonMuzzleZ();
  return (
    <group>
      {[-0.3, 0.3].map((x) => (
        <mesh key={x} position={[x, 0.88, 0.05]} rotation={[0.12, 0, x < 0 ? 0.32 : -0.32]}>
          <coneGeometry args={[0.095, 0.34, 12]} />
          <meshStandardMaterial color={accentColor} roughness={0.35} />
        </mesh>
      ))}
      <mesh position={[0, DRAGON_MUZZLE.y, muzzle]} scale={[0.25, 0.16, DRAGON_MUZZLE.halfDepth]}>
        <sphereGeometry args={[1, 20, 12]} />
        <meshStandardMaterial color={accentColor} roughness={0.42} transparent opacity={0.74} />
      </mesh>
      {[-0.07, 0.07].map((x) => (
        <mesh key={x} position={[x, 0.05, muzzle + DRAGON_MUZZLE.halfDepth * 0.86]} scale={[0.018, 0.012, 0.01]}>
          <sphereGeometry args={[1, 8, 6]} />
          <meshBasicMaterial color="#263449" />
        </mesh>
      ))}
      <mesh position={[0.72, -0.38, -0.18]} rotation={[0.2, 0.1, -0.92]}>
        <capsuleGeometry args={[0.07, 0.4, 8, 14]} />
        <meshStandardMaterial color={accentColor} roughness={0.42} />
      </mesh>
      <mesh position={[0.92, -0.18, -0.22]} rotation={[0, 0, -0.6]}>
        <coneGeometry args={[0.11, 0.2, 12]} />
        <meshStandardMaterial color={accentColor} roughness={0.42} />
      </mesh>
    </group>
  );
}
