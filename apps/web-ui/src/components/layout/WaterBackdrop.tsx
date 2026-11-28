import { useWorkspace } from '../../state/workspace';

export function WaterBackdrop() {
  const { state } = useWorkspace();
  return <div aria-hidden className="water-backdrop" data-backdrop={state.backdrop === 'clean' ? 'clean' : state.backdrop} />;
}
