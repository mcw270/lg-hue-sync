<script lang="ts">
  import { onDestroy } from 'svelte';
  import { Toggle } from './components/ui/toggle';
  import { Button } from './components/ui/button';
  import {
    FrozenPreview,
    drawPreview,
    groupHueZones,
    hueOrientation,
    rgbCss,
    validatePreviewFrame,
  } from './preview';
  import type {
    NormalizedRect,
    PreviewSettings,
    PreviewState,
    PreviewStatus,
  } from './preview-types';
  import {
    describePlacement,
    describeSampling,
    fullImage,
    hasBlackBars,
    sampledRegions,
  } from './sampling';

  let {
    status,
    settings,
    active,
  }: { status: PreviewStatus | null; settings: PreviewSettings | null; active: boolean } = $props();
  let visible = $state(true);
  let regions = $state(true);
  let live = $state(false);
  let liveFrame = $state.raw<PreviewState['frame']>(null);
  let preview = $state.raw<PreviewState>({
    busy: false,
    frame: null,
    rendered: null,
    message: 'Capture an HDMI frame to preview colour adjustments.',
  });
  const controller = new FrozenPreview((state) => {
    preview = state;
  });
  const devices = $derived(groupHueZones(status?.hue_zones || []));
  const image = $derived(status?.active_image ?? fullImage);
  const channelColors = $derived(new Map(status?.hue_colors || []));
  const position = (rect: NormalizedRect) =>
    `inset-inline-start:${rect.x_min * 100}%;inset-block-start:${rect.y_min * 100}%;` +
    `inline-size:${(rect.x_max - rect.x_min) * 100}%;block-size:${(rect.y_max - rect.y_min) * 100}%`;
  const supported = $derived(
    status?.pipeline_state === 'running' && status.capture_hardware === true,
  );
  const edges = $derived([
    {
      name: 'top',
      colors: Array.from({ length: 13 }, (_, index) => status?.nanoleaf_colors?.[16 + index]),
    },
    {
      name: 'right',
      colors: Array.from({ length: 7 }, (_, index) => status?.nanoleaf_colors?.[29 + index]),
    },
    {
      name: 'bottom',
      colors: Array.from({ length: 13 }, (_, index) =>
        index < 7 ? status?.nanoleaf_colors?.[7 - index] : status?.nanoleaf_colors?.[46 - index],
      ),
    },
    {
      name: 'left',
      colors: Array.from({ length: 7 }, (_, index) => status?.nanoleaf_colors?.[15 - index]),
    },
  ]);
  $effect(() => {
    controller.update(settings, active && visible && !live, supported);
  });
  $effect(() => {
    if (!live || !active || !visible || !supported) return;
    const stream = new EventSource('/api/preview/events');
    stream.onmessage = ({ data }) => {
      try {
        const frame = JSON.parse(data);
        if (frame === null) {
          liveFrame = null;
          return;
        }
        validatePreviewFrame(frame);
        liveFrame = frame;
      } catch {
        liveFrame = null;
      }
    };
    stream.onerror = () => (liveFrame = null);
    return () => {
      stream.close();
      liveFrame = null;
    };
  });
  onDestroy(() => controller.cancel());
</script>

<svelte:document
  onvisibilitychange={() => {
    visible = !document.hidden;
  }}
/>

<section class="card frame-editor" aria-labelledby="frameEditorTitle">
  <div class="preview-heading">
    <h2 id="frameEditorTitle">Colour preview</h2>
    <details class="preview-help">
      <summary aria-label="About colour preview">ⓘ</summary>
      <p>
        Capture an HDMI frame to preview colour adjustments. Sliders also change the lights. Peak
        highlights, spatial blending, temporal response and physical lamp colour are not simulated.
        Capture freezes one image; adjustments reuse it until you capture again.
      </p>
    </details>
  </div>
  <label><input type="checkbox" bind:checked={live} /> Live HDMI preview</label>
  <p class="preview-message" role="status" aria-live="polite">
    {live
      ? liveFrame
        ? 'Live captured image'
        : 'Waiting for active HDMI capture…'
      : preview.message}
  </p>
  <div
    class="screen"
    style:aspect-ratio={preview.rendered
      ? `${preview.rendered.width} / ${preview.rendered.height}`
      : '16 / 9'}
  >
    <div role="img" aria-label="Captured HDMI frame with current colour adjustments">
      <canvas
        width="128"
        height="72"
        aria-hidden="true"
        {@attach (canvas) => {
          $effect(() => {
            const frame = live ? liveFrame : preview.rendered;
            if (frame) drawPreview(canvas, frame);
            else canvas.getContext('2d')?.clearRect(0, 0, canvas.width, canvas.height);
          });
        }}
      ></canvas>
    </div>
    {#if regions}
      <div class="zones" aria-hidden="true">
        {#if hasBlackBars(image)}
          <div class="active-image" style={position(image)}></div>
        {/if}
        {#each sampledRegions(status?.hue_zones || [], image) as region (region.key)}
          {@const color = channelColors.get(region.zone.channel_id)}
          <div
            class="zone"
            style={`${position(region)};border-color:${rgbCss(color)};background:${rgbCss(color, 0.35)}`}
          >
            <span class="zone-name">{region.zone.channel_id}</span>
          </div>
        {/each}
      </div>
      {#if status?.nanoleaf_colors?.length}
        {#each edges as edge (edge.name)}
          <div class={`edge edge-${edge.name}`} aria-hidden="true">
            {#each edge.colors as color, index (`${edge.name}-${index}`)}<span
                style:background={rgbCss(color)}
              ></span>{/each}
          </div>
        {/each}
      {/if}
    {/if}
  </div>
  {#if regions && devices.length}
    <div class="legend">
      <p class="preview-message">
        Outlines show exactly what each light samples.{hasBlackBars(image)
          ? ' The dashed line is the picture inside the black bars.'
          : ''}
      </p>
      {#each devices as device (device.key)}
        {@const orientation = hueOrientation(device.positions)}
        <h3>{device.name}{orientation ? ` · ${orientation}` : ''}</h3>
        <ul>
          {#each device.channels as zone (zone.channel_id)}
            <li>
              <span
                class="swatch"
                style:background={rgbCss(channelColors.get(zone.channel_id))}
                aria-hidden="true"
              ></span>
              <strong>{zone.channel_id}</strong>
              {describeSampling(zone)}
              <span class="placement">
                Placed {describePlacement(zone.hue_channel_position)} in the Hue app
              </span>
            </li>
          {/each}
        </ul>
      {/each}
    </div>
  {/if}
  <div class="preview-actions">
    <Button
      onclick={() => controller.capture()}
      disabled={live || !active || !visible || !supported || !settings || preview.busy}
    >
      <svg
        width="18"
        height="18"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="1.8"
        aria-hidden="true"
      >
        <path d="m8 6 2-3h4l2 3h4a1 1 0 0 1 1 1v13H3V7a1 1 0 0 1 1-1Z" /><circle
          cx="12"
          cy="12"
          r="4"
        />
      </svg>
      Capture frame
    </Button>
    <Toggle variant="outline" bind:pressed={regions}>Light regions</Toggle>
  </div>
</section>

<style>
  .frame-editor {
    display: grid;
    gap: 0.75rem;
  }
  .preview-heading,
  .preview-actions {
    display: flex;
    align-items: center;
    gap: 0.75rem;
  }
  .preview-heading h2 {
    font-size: 0.95rem;
    font-weight: 650;
  }
  .preview-help {
    position: relative;
    margin-inline-start: auto;
  }
  .preview-help summary {
    display: grid;
    place-items: center;
    min-inline-size: 44px;
    min-block-size: 44px;
    cursor: pointer;
    list-style: none;
    color: var(--text-muted);
  }
  .preview-help summary::after {
    content: none;
  }
  .preview-help summary::-webkit-details-marker {
    display: none;
  }
  .preview-help summary:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  .preview-help summary:active {
    opacity: 0.75;
  }
  .preview-help p {
    position: absolute;
    z-index: 5;
    inset-block-start: 100%;
    inset-inline-end: 0;
    inline-size: min(20rem, 75vw);
    padding: 0.8rem;
    border: 1px solid var(--card-border);
    border-radius: 0.75rem;
    background: var(--card-bg);
    color: var(--text);
    font-size: 0.8rem;
    box-shadow: 0 0.5rem 1.5rem var(--card-shadow);
  }
  .preview-message {
    color: var(--text-muted);
    font-size: 0.75rem;
    line-height: 1.5;
  }
  .screen {
    position: relative;
    overflow: clip;
    inline-size: 100%;
    border: 1px solid var(--card-border);
    border-radius: 1rem;
    background: oklch(0.13 0.02 260);
  }
  canvas {
    position: absolute;
    inset: 0;
    inline-size: 100%;
    block-size: 100%;
    display: block;
  }
  .zones {
    position: absolute;
    inset: 0;
    pointer-events: none;
  }
  .zone {
    position: absolute;
    overflow: clip;
    border: 1px solid;
    border-radius: 0.25rem;
  }
  .zone-name {
    display: block;
    inline-size: fit-content;
    max-inline-size: calc(100% - 0.5rem);
    margin: 0.3rem;
    padding: 0.1rem 0.25rem;
    border-radius: 0.2rem;
    overflow: clip;
    text-overflow: ellipsis;
    white-space: nowrap;
    background: oklch(0 0 none / 0.8);
    color: oklch(1 0 none);
    font-size: 0.58rem;
    line-height: 1.25;
    font-weight: 700;
  }
  .active-image {
    position: absolute;
    border: 1px dashed oklch(1 0 none / 0.7);
  }
  .legend {
    display: grid;
    gap: 0.35rem;
    font-size: 0.75rem;
  }
  .legend h3 {
    font-weight: 650;
  }
  .legend li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.4rem;
  }
  .swatch {
    inline-size: 0.9rem;
    block-size: 0.9rem;
    border: 1px solid var(--card-border);
    border-radius: 0.2rem;
  }
  .placement {
    color: var(--text-muted);
  }
  .edge {
    position: absolute;
    display: flex;
    pointer-events: none;
  }
  .edge-top,
  .edge-bottom {
    inset-inline: 0;
    block-size: 8px;
  }
  .edge-top {
    inset-block-start: 0;
  }
  .edge-bottom {
    inset-block-end: 0;
  }
  .edge-left,
  .edge-right {
    inset-block: 0;
    inline-size: 8px;
    flex-direction: column;
  }
  .edge-left {
    inset-inline-start: 0;
  }
  .edge-right {
    inset-inline-end: 0;
  }
  .edge span {
    flex: 1;
  }
  .preview-actions {
    flex-wrap: wrap;
  }
  .preview-actions :global(button) {
    flex: 1;
    min-inline-size: 8rem;
  }
</style>
