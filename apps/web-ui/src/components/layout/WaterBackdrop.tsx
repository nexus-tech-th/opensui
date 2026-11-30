import { useWorkspace } from '../../state/workspace';

/** Decorative only. Its look is in styles.css, which also dims it per theme and stills it on request. */
export function WaterBackdrop() {
  const { state } = useWorkspace();
  return <div aria-hidden className="water-backdrop" data-backdrop={state.backdrop} />;
}
