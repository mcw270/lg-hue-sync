import { expect, test } from 'bun:test';
import type { HueZone } from './preview-types';
import { describePlacement, describeSampling, hasBlackBars, sampledRegions } from './sampling';

const corner: HueZone = {
  channel_id: 4,
  name: 'Backlight · Segment 3',
  hue_channel_position: [-0.4, 0.8, 0.4],
  x_min: 0,
  x_max: 0.25,
  y_min: 0,
  y_max: 0.25,
  edge_regions: [
    { edge: 'left', x_min: 0, x_max: 0.12, y_min: 0, y_max: 0.25 },
    { edge: 'top', x_min: 0, x_max: 0.25, y_min: 0, y_max: 0.12 },
  ],
};

test('a corner channel shows both sampled strips, not its enclosing box', () => {
  const regions = sampledRegions([corner]);
  expect(regions.map(({ x_max, y_max }) => [x_max, y_max])).toEqual([
    [0.12, 0.25],
    [0.25, 0.12],
  ]);
  expect(describeSampling(corner)).toBe('Left and top edges');
  expect(describePlacement(corner.hue_channel_position)).toBe('upper left');
});

test('regions move inside detected black bars', () => {
  const image = { x_min: 0, x_max: 1, y_min: 0.125, y_max: 0.875 };
  const [, top] = sampledRegions([corner], image);
  expect(top.y_min).toBeCloseTo(0.125);
  expect(top.y_max).toBeCloseTo(0.215);
  expect(hasBlackBars(image)).toBe(true);
});

test('room-projected channels show their own box', () => {
  const room = { ...corner, edge_regions: undefined };
  expect(sampledRegions([room])).toHaveLength(1);
  expect(sampledRegions([room])[0].x_max).toBe(0.25);
  expect(describeSampling(room)).toBe('Room projection');
});
