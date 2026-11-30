import { useContext, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { View } from '@react-three/drei/web/View';
import { useReducedMotion } from '../../hooks/useReducedMotion';
import { cx, isActiveStatus } from '../../lib/utils';
import { CssDroplet } from './CssDroplet';
import { DropletScene } from './DropletScene';
import type { DropletViewProps } from './DropletView';
import { registerDropletFrameNeeds, shouldRenderDroplets, type FrameRegistration } from './frameBudget';
import { DropletSuspendContext } from './suspend';
import { createDropletRecord, registerDroplet, sweepDroplets } from './viewRegistry';

export default function DropletViewImpl({
  config,
  status,
  className,
  style,
  spin = false,
  scale = 1.04,
  label,
  modal = false,
  size = 'sm',
  celebrating = false,
  orbitColors,
  hideAlert = false,
}: DropletViewProps) {
  const suspended = useContext(DropletSuspendContext);
  const reducedMotion = useReducedMotion();
  const container = useRef<HTMLDivElement>(null);
  const [record] = useState(createDropletRecord);
  const [hovered, setHovered] = useState(false);
  const [onScreen, setOnScreen] = useState(true);
  const [occluded, setOccluded] = useState(false);
  const [painted, setPainted] = useState(false);
  const [nudge, setNudge] = useState(0);
  const registration = useRef<FrameRegistration | null>(null);

  const visible = (modal || !suspended) && onScreen;
  const drawing = visible && !occluded;
  const active = celebrating || isActiveStatus(status);
  // Only hero slots are large; every `sm` and `md` slot is an avatar of about 28 to 44px.
  const compact = size !== 'hero';

  useLayoutEffect(() => {
    record.element = container.current;
    record.clippers = null;
    record.onOcclusionChange = setOccluded;
    record.onFirstPaint = () => setPainted(true);
    return registerDroplet(record);
  }, [record]);

  // IntersectionObserver accounts for scroll-container clipping, so scrolled-away rows cost nothing.
  useEffect(() => {
    const element = container.current;
    if (!element || typeof IntersectionObserver === 'undefined') return;
    const observer = new IntersectionObserver((entries) => {
      const entry = entries[entries.length - 1];
      if (entry) setOnScreen(entry.isIntersecting);
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const element = container.current;
    if (!element || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      if (!shouldRenderDroplets(document.hidden)) sweepDroplets();
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const handle = registerDropletFrameNeeds({ active: false, hovered: false, visible: false });
    registration.current = handle;
    return () => {
      handle.release();
      registration.current = null;
    };
  }, []);

  useEffect(() => {
    registration.current?.update({ active, hovered, visible: drawing });
  }, [active, hovered, drawing]);

  return (
    <div
      ref={container}
      className={cx('sui-droplet-view overflow-visible', className)}
      style={style}
      onPointerEnter={() => setHovered(true)}
      onPointerLeave={() => setHovered(false)}
      onPointerDown={() => setNudge((value) => value + 1)}
      aria-label={label ?? 'Living 3D Sui Droplet'}
      role="img"
    >
      {!(painted && drawing) && (
        <CssDroplet
          config={config}
          status={status}
          celebrating={celebrating}
          compact={compact}
          scale={scale}
          orbitColors={orbitColors}
          hideAlert={hideAlert}
        />
      )}
      <View className="absolute inset-0" frames={Infinity} visible={drawing}>
        <DropletScene
          config={config}
          status={status}
          record={record}
          detail={size === 'hero' ? 'full' : 'lite'}
          hovered={hovered}
          spin={spin}
          scale={scale}
          reducedMotion={reducedMotion}
          celebrating={celebrating}
          orbitColors={orbitColors}
          nudge={nudge}
          hideAlert={hideAlert}
          compact={compact}
        />
      </View>
    </div>
  );
}
