/**
 * Frame and page navigation with animation playback.
 *
 * Playback uses each frame's own `duration_ms` from the inspection result — not a fixed
 * frame rate — so a GIF with mixed delays plays at its real timing. Frames with no
 * declared duration are labelled and held for the format's documented default rather than
 * being silently retimed.
 */
import { useEffect, useRef } from "react";
import { ChevronLeft, ChevronRight, Pause, Play, SkipBack } from "lucide-react";
import type { FrameInfo } from "../../bindings/inspect";
import { Badge, Explanation, IconButton, InfoAffordance, Separator } from "../ui/primitives";
import { useViewerStore } from "../../store/viewer-store";

/** GIF's de-facto default when a frame declares a delay of 0 or none. */
const DEFAULT_FRAME_MS = 100;

export function frameDuration(frame: FrameInfo | undefined): { ms: number; declared: boolean } {
  const declared = frame?.duration_ms ?? null;
  if (declared === null || declared <= 0) return { ms: DEFAULT_FRAME_MS, declared: false };
  return { ms: declared, declared: true };
}

export function FrameBar({
  frames,
  isAnimation,
  loopCount,
}: {
  frames: FrameInfo[];
  isAnimation: boolean;
  loopCount: number | null;
}): React.ReactNode {
  const frameIndex = useViewerStore((s) => s.frameIndex);
  const playing = useViewerStore((s) => s.playing);
  const setFrame = useViewerStore((s) => s.setFrame);
  const setPlaying = useViewerStore((s) => s.setPlaying);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const count = frames.length;
  const clamped = Math.min(frameIndex, Math.max(0, count - 1));

  useEffect(() => {
    if (timer.current !== null) {
      clearTimeout(timer.current);
      timer.current = null;
    }
    if (!playing || !isAnimation || count <= 1) return;
    const { ms } = frameDuration(frames[clamped]);
    timer.current = setTimeout(() => {
      setFrame((clamped + 1) % count);
    }, ms);
    return () => {
      if (timer.current !== null) clearTimeout(timer.current);
      timer.current = null;
    };
  }, [playing, isAnimation, clamped, count, frames, setFrame]);

  if (count <= 1) return null;

  const current = frames[clamped];
  const duration = frameDuration(current);
  const totalMs = frames.reduce((sum, frame) => sum + frameDuration(frame).ms, 0);

  return (
    <div className="space-y-1 border-t border-border bg-panel px-3 py-1.5">
      <div className="flex items-center gap-1">
        <span className="do-subtitle">{isAnimation ? "Frames" : "Pages"}</span>
        <Separator vertical className="mx-1 h-4" />
        <IconButton
          label={isAnimation ? "First frame" : "First page"}
          icon={<SkipBack size={13} />}
          onClick={() => {
            setFrame(0);
          }}
        />
        <IconButton
          label={isAnimation ? "Previous frame (,)" : "Previous page (,)"}
          icon={<ChevronLeft size={14} />}
          disabled={clamped === 0}
          onClick={() => {
            setFrame(clamped - 1);
          }}
        />
        <span className="min-w-16 text-center font-mono text-2xs tabular-nums text-fg">
          {clamped + 1} / {count}
        </span>
        <IconButton
          label={isAnimation ? "Next frame (.)" : "Next page (.)"}
          icon={<ChevronRight size={14} />}
          disabled={clamped >= count - 1}
          onClick={() => {
            setFrame(clamped + 1);
          }}
        />
        {isAnimation ? (
          <IconButton
            label={playing ? "Pause playback" : "Play the animation at its declared frame timing"}
            icon={playing ? <Pause size={13} /> : <Play size={13} />}
            pressed={playing}
            onClick={() => {
              setPlaying(!playing);
            }}
          />
        ) : null}
        <div className="flex-1" />
        {isAnimation ? (
          <Badge tone={duration.declared ? "neutral" : "warn"}>
            {duration.declared ? `${String(duration.ms)} ms` : `${String(duration.ms)} ms (not declared)`}
          </Badge>
        ) : null}
      </div>

      <input
        type="range"
        min={0}
        max={count - 1}
        step={1}
        value={clamped}
        aria-label={isAnimation ? "Frame" : "Page"}
        className="w-full accent-[var(--do-accent)]"
        onChange={(event) => {
          setFrame(Number(event.target.value));
        }}
      />

      {/*
        § 10: the totals are data and stay as mono chips; the two sentences about default
        delays and about discarding the other pages are on the ⓘ.
      */}
      <div className="flex flex-wrap items-center gap-1.5">
        <Badge tone="neutral" className="font-mono">
          {count} {isAnimation ? "frames" : "pages"}
        </Badge>
        {isAnimation ? (
          <>
            <Badge tone="neutral" className="font-mono">
              {totalMs} ms total
            </Badge>
            <Badge tone={loopCount === null ? "warn" : "neutral"} className="font-mono">
              {loopCount === null
                ? "no loop count"
                : loopCount === 0
                  ? "loops forever"
                  : `loops ${String(loopCount)}×`}
            </Badge>
            {current && (current.disposal ?? current.blend) ? (
              <Badge tone="neutral" className="font-mono">
                {current.disposal ?? "unspecified"} · {current.blend ?? "unspecified"}
              </Badge>
            ) : null}
          </>
        ) : (
          <Badge tone="warn" title="Choosing one page for export discards the others.">
            Discards other pages
          </Badge>
        )}
        <InfoAffordance label={isAnimation ? "Frames" : "Pages"} side="top">
          {isAnimation ? (
            <>
              <Explanation>
                Playback uses each frame&rsquo;s own declared duration, not a fixed frame rate. Frames without
                a declared delay are held for {DEFAULT_FRAME_MS} ms and marked as undeclared, not retimed
                silently.
              </Explanation>
              {loopCount === null ? (
                <Explanation tone="warn">The source declares no loop count.</Explanation>
              ) : null}
            </>
          ) : (
            <Explanation>
              Choosing one page for export discards the others; the frames section of the settings panel makes
              that an explicit choice.
            </Explanation>
          )}
        </InfoAffordance>
      </div>
    </div>
  );
}
