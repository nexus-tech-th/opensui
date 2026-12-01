/**
 * Open dialogs and popovers, oldest first. Only the top layer answers the keyboard, so Escape closes
 * one thing at a time: the popover inside a dialog, then the dialog, never both, never the wrong one.
 */
const layers: object[] = [];

export interface Layer {
  isTop: () => boolean;
  release: () => void;
}

export function pushLayer(): Layer {
  const token = {};
  layers.push(token);
  return {
    isTop: () => layers[layers.length - 1] === token,
    release: () => {
      const index = layers.indexOf(token);
      if (index >= 0) layers.splice(index, 1);
    },
  };
}
