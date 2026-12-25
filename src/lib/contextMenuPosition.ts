/**
 * Viewport-safe context menu positioning helper (ASI-41).
 *
 * Uses the rendered (measured) width and height of the menu to flip it upward
 * or leftward when opening near the viewport edge, then clamps to a small
 * margin so it never renders outside the visible window.
 */
export function computeContextMenuPosition(
  anchorX: number,
  anchorY: number,
  menuWidth: number,
  menuHeight: number,
  viewportWidth: number,
  viewportHeight: number,
  margin = 8
): { left: number; top: number } {
  let left = anchorX;
  if (left + menuWidth + margin > viewportWidth) {
    left = anchorX - menuWidth;
  }
  if (left + menuWidth + margin > viewportWidth) {
    left = viewportWidth - menuWidth - margin;
  }
  if (left < margin) {
    left = margin;
  }

  let top = anchorY;
  if (top + menuHeight + margin > viewportHeight) {
    top = anchorY - menuHeight;
  }
  if (top + menuHeight + margin > viewportHeight) {
    top = viewportHeight - menuHeight - margin;
  }
  if (top < margin) {
    top = margin;
  }

  return { left: Math.round(left), top: Math.round(top) };
}
