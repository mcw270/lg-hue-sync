import type { ActiveImage, HueZone, NormalizedRect } from './preview-types';

export const fullImage: ActiveImage = { x_min: 0, x_max: 1, y_min: 0, y_max: 1 };

export interface SampledRegion extends NormalizedRect {
  key: string;
  zone: HueZone;
}

/** Zone coordinates are relative to the picture; the preview shows the whole captured frame. */
function toFrame(rect: NormalizedRect, image: ActiveImage): NormalizedRect {
  const width = image.x_max - image.x_min;
  const height = image.y_max - image.y_min;
  return {
    x_min: image.x_min + rect.x_min * width,
    x_max: image.x_min + rect.x_max * width,
    y_min: image.y_min + rect.y_min * height,
    y_max: image.y_min + rect.y_max * height,
  };
}

/** Exactly what the TV samples: one region per edge strip, or the zone's own box. */
export function sampledRegions(zones: HueZone[], image: ActiveImage = fullImage): SampledRegion[] {
  return zones.flatMap((zone) =>
    (zone.edge_regions?.length ? zone.edge_regions : [zone]).map((rect, index) => ({
      key: `${zone.channel_id}-${index}`,
      zone,
      ...toFrame(rect, image),
    })),
  );
}

export function hasBlackBars(image: ActiveImage): boolean {
  return image.x_min > 0 || image.y_min > 0 || image.x_max < 1 || image.y_max < 1;
}

export function describeSampling(zone: HueZone): string {
  if (!zone.edge_regions?.length) return 'Room projection';
  const edges = zone.edge_regions.map(({ edge }) => edge).join(' and ');
  return `${edges[0].toUpperCase()}${edges.slice(1)} edge${zone.edge_regions.length > 1 ? 's' : ''}`;
}

/** Where the Hue app places the light, which is not necessarily what it samples. */
export function describePlacement(position?: number[] | null): string {
  if (!position) return 'unknown';
  const [x, , z] = position;
  const vertical = z > 0.1 ? 'upper' : z < -0.1 ? 'lower' : 'middle';
  const horizontal = x > 0.1 ? 'right' : x < -0.1 ? 'left' : 'centre';
  return `${vertical} ${horizontal}`;
}
