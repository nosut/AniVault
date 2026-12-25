import { expect, it, vi } from 'vitest';
import { singleClick } from './a11y';

it('ignores the second half of a double-click, and nothing else', () => {
  const act = vi.fn();
  const handler = singleClick(act);
  handler({ detail: 2 } as MouseEvent);
  expect(act).not.toHaveBeenCalled();
  handler({ detail: 1 } as MouseEvent);
  handler({ detail: 0 } as MouseEvent); // keyboard
  expect(act).toHaveBeenCalledTimes(2);
});
