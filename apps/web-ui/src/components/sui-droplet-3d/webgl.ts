let cached: boolean | null = null;

/** Probed once. Without WebGL2 the app keeps working with the CSS droplets. */
export function supportsWebGL2(): boolean {
  if (cached !== null) return cached;
  try {
    const context = document.createElement('canvas').getContext('webgl2');
    cached = Boolean(context);
    context?.getExtension('WEBGL_lose_context')?.loseContext();
  } catch {
    cached = false;
  }
  return cached;
}
