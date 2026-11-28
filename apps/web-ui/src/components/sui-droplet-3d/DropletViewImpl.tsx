import { useEffect, useRef, useState, type CSSProperties } from 'react';
import { View } from '@react-three/drei/web/View';
import type { AgentStatus, SuiDropletConfig } from '../../types/protocol';
import { cx, isActiveStatus } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import { DropletScene } from './DropletScene';
import { registerDropletFrameNeeds, type FrameRegistration } from './frameBudget';

interface DropletViewProps {
  config: SuiDropletConfig;
  status: AgentStatus;
  className?: string;
  style?: CSSProperties;
  spin?: boolean;
  scale?: number;
  label?: string;
  modal?: boolean;
}

export default function DropletViewImpl({ config, status, className, style, spin = false, scale = 0.82, label, modal = false }: DropletViewProps) {
  const { state } = useWorkspace();
  const [hovered, setHovered] = useState(false);
  const registration = useRef<FrameRegistration | null>(null);
  const visible = modal || !state.studioOpen;

  useEffect(() => {
    registration.current = registerDropletFrameNeeds({ active: isActiveStatus(status), hovered });
    return () => registration.current?.release();
  }, []);

  useEffect(() => {
    registration.current?.update({ active: visible && isActiveStatus(status), hovered: visible && hovered });
  }, [status, hovered, visible]);

  return (
    <div
      className={cx('sui-droplet-view relative overflow-visible', className)}
      style={style}
      onPointerEnter={() => setHovered(true)}
      onPointerLeave={() => setHovered(false)}
      aria-label={label ?? 'Living 3D Sui Droplet'}
      role="img"
    >
      <div className="absolute inset-[14%] -z-0 rounded-full opacity-35 blur-md" style={{ background: config.core_glow_color }} />
      <View className="absolute inset-0" frames={Infinity} visible={visible}>
        <DropletScene config={config} status={status} hovered={hovered} spin={spin} scale={scale} />
      </View>
    </div>
  );
}
