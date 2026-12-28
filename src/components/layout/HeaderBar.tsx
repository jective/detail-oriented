/**
 * Application header: identity, the dialogs that are not a panel, and the export action.
 *
 * The export button lives here rather than in the settings panel so that it stays reachable
 * in the compact layout, where the three panels become tabs (brief §9: narrow windows may
 * hide panels but never the export actions).
 *
 * The wordmark is the one place the display serif appears at size; everything else in the
 * header is quiet — icon buttons in the muted colour, and the single ink-filled Export.
 */
import {
  BarChart3,
  BookOpen,
  Crosshair,
  Download,
  Info,
  Keyboard,
  Monitor,
  Moon,
  Play,
  Ruler,
  Save,
  Sun,
  Tags,
} from "lucide-react";
import { Wordmark } from "../../icons";
import { useAppStore, type ThemePreference } from "../../store/app-store";
import { useQueueStore } from "../../store/queue-store";
import { Button, IconButton, Separator } from "../ui/primitives";

const THEME_CYCLE: Record<ThemePreference, ThemePreference> = {
  system: "light",
  light: "dark",
  dark: "system",
};

const THEME_LABEL: Record<ThemePreference, string> = {
  system: "Theme: follow the operating system",
  light: "Theme: light",
  dark: "Theme: dark",
};

export function HeaderBar(): React.ReactNode {
  const theme = useAppStore((s) => s.theme);
  const setTheme = useAppStore((s) => s.setTheme);
  const motion = useAppStore((s) => s.motion);
  const setMotion = useAppStore((s) => s.setMotion);
  const openDialog = useAppStore((s) => s.openDialog);
  const demoMode = useAppStore((s) => s.demoMode);
  const compact = useAppStore((s) => s.compact);
  const itemCount = useQueueStore((s) => s.items.length);

  const ThemeIcon = theme === "light" ? Sun : theme === "dark" ? Moon : Monitor;

  return (
    <header className="flex min-h-[52px] shrink-0 flex-wrap items-center gap-x-1 gap-y-1 border-b border-border bg-panel px-4 py-1.5">
      <Wordmark compact={compact} className="mr-3 shrink-0" />

      {/*
        UI contract § 10 rule 10: the banner keeps its place and loses its sentence. Two
        words is enough to be unmissable; the full statement of what is fabricated is the
        tooltip, and About › Codec capabilities repeats it where the fake registry is shown.
      */}
      {demoMode ? (
        <span
          role="status"
          className="rounded-[3px] bg-elev px-1.5 py-0.5 text-2xs font-semibold text-fg-muted"
          title="No encoder is running. Every image, size, score and duration on screen is fabricated demo data produced by the labelled test double, so that the interface can be used in a browser."
        >
          Demo data
        </span>
      ) : null}

      <div className="flex-1" />

      <IconButton
        label="Metadata inspector"
        icon={<Tags size={15} strokeWidth={1.6} />}
        onClick={() => {
          openDialog("metadata");
        }}
      />
      <IconButton
        label="Histograms"
        icon={<BarChart3 size={15} strokeWidth={1.6} />}
        onClick={() => {
          openDialog("histograms");
        }}
      />
      <IconButton
        label="Measured comparison"
        icon={<Ruler size={15} strokeWidth={1.6} />}
        onClick={() => {
          openDialog("metrics");
        }}
      />
      <IconButton
        label="Optimize to target"
        icon={<Crosshair size={15} strokeWidth={1.6} />}
        onClick={() => {
          openDialog("optimize");
        }}
      />

      <Separator vertical className="mx-1.5 h-5" />

      <IconButton
        label="Presets"
        icon={<BookOpen size={15} strokeWidth={1.6} />}
        onClick={() => {
          openDialog("presets");
        }}
      />
      <IconButton
        label="Projects"
        icon={<Save size={15} strokeWidth={1.6} />}
        onClick={() => {
          openDialog("projects");
        }}
      />
      <IconButton
        label="About · Codec capabilities"
        icon={<Info size={15} strokeWidth={1.6} />}
        onClick={() => {
          openDialog("capabilities");
        }}
      />
      <IconButton
        label="Keyboard shortcuts (F1)"
        icon={<Keyboard size={15} strokeWidth={1.6} />}
        onClick={() => {
          openDialog("help");
        }}
      />

      <Separator vertical className="mx-1.5 h-5" />

      <IconButton
        label={`${THEME_LABEL[theme]} — click to change`}
        icon={<ThemeIcon size={15} strokeWidth={1.6} />}
        onClick={() => {
          setTheme(THEME_CYCLE[theme]);
        }}
      />
      <IconButton
        label={
          motion === "off"
            ? "Animation: off — click to follow the operating system"
            : motion === "on"
              ? "Animation: on — click to turn it off"
              : "Animation: follows the operating system — click to force it on"
        }
        icon={<Play size={15} strokeWidth={1.6} />}
        pressed={motion === "off"}
        onClick={() => {
          setMotion(motion === "system" ? "on" : motion === "on" ? "off" : "system");
        }}
      />

      <Button
        variant="primary"
        icon={<Download size={14} strokeWidth={1.8} />}
        disabled={itemCount === 0}
        className="ml-2 h-8 px-4 text-[13px]"
        onClick={() => {
          openDialog("batch");
        }}
      >
        Export…
      </Button>
    </header>
  );
}
