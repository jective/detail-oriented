/**
 * Whole-application tests against the labelled `FakeIpc`.
 *
 * These cover the shell contract: the three panels exist and are reachable, the demo-mode
 * warning is unmissable, the theme and motion preferences reach `<html>`, the keyboard
 * shortcuts are wired to the same state the visible controls change, and the compact
 * layout keeps the export action available.
 *
 * They say nothing about encoding: the double compresses nothing and the UI says so.
 */
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { App } from "./App";
import { FakeIpc } from "./ipc/fake/fake-ipc";
import { resetAppStore, useAppStore } from "./store/app-store";
import { resetBatchStore } from "./store/batch-store";
import { resetLibraryStore } from "./store/library-store";
import { resetMetricsStores } from "./store/metrics-store";
import { resetPreviewStore } from "./store/preview-store";
import { resetQueueStore, useQueueStore } from "./store/queue-store";
import { resetSettingsStore, useSettingsStore } from "./store/settings-store";
import { resetViewerStore, useViewerStore } from "./store/viewer-store";

let fake: FakeIpc;

/** jsdom's window is 1024px wide, which is below the compact breakpoint. */
function setWindowWidth(width: number): void {
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
  window.dispatchEvent(new Event("resize"));
}

async function renderApp(): Promise<void> {
  render(<App client={fake} />);
  // The shell shows a loading state until `app_settings_get` and `capabilities` resolve.
  await waitFor(() => {
    expect(screen.queryByText("Starting DetailOriented Pro…")).toBeNull();
  });
}

beforeEach(() => {
  resetAppStore();
  resetQueueStore();
  resetSettingsStore();
  resetBatchStore();
  resetPreviewStore();
  resetViewerStore();
  resetLibraryStore();
  resetMetricsStores();
  document.documentElement.removeAttribute("data-theme");
  document.documentElement.removeAttribute("data-motion");
  setWindowWidth(1600);
  fake = new FakeIpc({ latencyMs: 0 });
});

afterEach(() => {
  fake.dispose();
});

describe("application shell", () => {
  it("renders the three panels side by side on a wide window", async () => {
    await renderApp();
    expect(screen.getByRole("region", { name: "Queue" })).toBeTruthy();
    expect(screen.getByRole("region", { name: "Viewer" })).toBeTruthy();
    expect(screen.getByRole("region", { name: "Export settings" })).toBeTruthy();
  });

  it("labels the fake IPC unmistakably, so nothing on screen can be mistaken for real work", async () => {
    await renderApp();
    // The banner is two words since the § 10 copy pass ("Demo data — no real encoding"
    // was a sentence in a chip). What matters for honesty is unchanged and is still
    // asserted: the marker is present, it is a live-region status, and the full statement
    // of what is fabricated is on it.
    const banner = screen.getByText("Demo data");
    expect(banner).toBeTruthy();
    expect(banner.getAttribute("role")).toBe("status");
    expect(banner.getAttribute("title")).toContain("fabricated");
    expect(banner.getAttribute("title")).toContain("No encoder is running");
    expect(within(screen.getByRole("contentinfo", { name: "Status" })).getByText(/demo IPC/)).toBeTruthy();
  });

  it("loads the queue and the capability registry from the client it was given", async () => {
    await renderApp();
    await waitFor(() => {
      expect(useQueueStore.getState().items.length).toBeGreaterThan(0);
    });
    expect(useAppStore.getState().registry).not.toBeNull();
  });

  it("shows the capability error state instead of an empty format list when the probe fails", async () => {
    fake.dispose();
    fake = new FakeIpc({ latencyMs: 0, failCapabilities: true });
    await renderApp();
    await waitFor(() => {
      expect(useAppStore.getState().registryError).not.toBeNull();
    });
    // Every destination is refused with the reason, rather than silently offering none.
    expect(screen.getByLabelText("Destination format")).toBeTruthy();
  });
});

describe("theme and motion", () => {
  it("leaves data-theme off for 'system' so prefers-color-scheme decides", async () => {
    await renderApp();
    expect(document.documentElement.hasAttribute("data-theme")).toBe(false);
  });

  it("cycles system → light → dark → system from the header control", async () => {
    const user = userEvent.setup();
    await renderApp();
    const button = screen.getByRole("button", { name: /Theme: follow the operating system/ });
    await user.click(button);
    expect(document.documentElement.getAttribute("data-theme")).toBe("light");

    await user.click(screen.getByRole("button", { name: /Theme: light/ }));
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");

    await user.click(screen.getByRole("button", { name: /Theme: dark/ }));
    expect(document.documentElement.hasAttribute("data-theme")).toBe(false);
  });

  it("writes data-motion so one CSS rule disables every transition", async () => {
    const user = userEvent.setup();
    await renderApp();
    // The OS is not asking for reduced motion in jsdom, so "system" resolves to full.
    expect(document.documentElement.getAttribute("data-motion")).toBe("full");

    await user.click(screen.getByRole("button", { name: /Animation: follows the operating system/ }));
    expect(document.documentElement.getAttribute("data-motion")).toBe("full");

    await user.click(screen.getByRole("button", { name: /Animation: on/ }));
    expect(document.documentElement.getAttribute("data-motion")).toBe("reduced");
    expect(useAppStore.getState().motion).toBe("off");
  });
});

describe("keyboard", () => {
  it("opens the shortcut reference with F1 and closes it with Escape", async () => {
    const user = userEvent.setup();
    await renderApp();

    await user.keyboard("{F1}");
    expect(await screen.findByRole("dialog", { name: "Keyboard shortcuts" })).toBeTruthy();

    await user.keyboard("{Escape}");
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Keyboard shortcuts" })).toBeNull();
    });
  });

  it("drives the viewer zoom from the number keys", async () => {
    const user = userEvent.setup();
    await renderApp();

    await user.keyboard("2");
    expect(useViewerStore.getState().zoom).toBe(1);
    await user.keyboard("3");
    expect(useViewerStore.getState().zoom).toBe(2);
    await user.keyboard("1");
    expect(useViewerStore.getState().zoom).toBe("fit");
  });

  it("toggles before/after with Space and the pixel grid with G", async () => {
    const user = userEvent.setup();
    await renderApp();

    const before = useViewerStore.getState().showingBefore;
    await user.keyboard("[Space]");
    expect(useViewerStore.getState().showingBefore).toBe(!before);

    const grid = useViewerStore.getState().showPixelGrid;
    await user.keyboard("g");
    expect(useViewerStore.getState().showPixelGrid).toBe(!grid);
  });

  it("undoes and redoes a parameter change with Ctrl+Z and Ctrl+Y", async () => {
    const user = userEvent.setup();
    await renderApp();

    useSettingsStore.getState().setParam([], "encode.quality", 42, "Quality");
    expect(useSettingsStore.getState().base.encode).toMatchObject({ quality: 42 });

    await user.keyboard("{Control>}z{/Control}");
    expect(useSettingsStore.getState().base.encode).not.toMatchObject({ quality: 42 });

    await user.keyboard("{Control>}y{/Control}");
    expect(useSettingsStore.getState().base.encode).toMatchObject({ quality: 42 });
  });

  it("selects the whole visible queue with Ctrl+A", async () => {
    const user = userEvent.setup();
    await renderApp();
    await waitFor(() => {
      expect(useQueueStore.getState().items.length).toBeGreaterThan(0);
    });

    await user.keyboard("{Control>}a{/Control}");
    expect(useQueueStore.getState().selection.length).toBe(useQueueStore.getState().items.length);
  });

  it("does not fire shortcuts while the user is typing in a field", async () => {
    const user = userEvent.setup();
    await renderApp();

    const zoomBefore = useViewerStore.getState().zoom;
    const search = screen.getByLabelText("Filter the queue by file name or path");
    // Focus is set directly rather than by clicking: the jsdom shim gives every element the
    // full viewport as its box, so the panel group treats a click anywhere as landing in a
    // separator hit target and swallows the focus. What is under test is the handler's
    // behaviour once a text field has focus, which this reproduces exactly.
    search.focus();
    await user.keyboard("2");
    expect(useQueueStore.getState().filter.text).toBe("2");
    // "2" is the zoom-to-100% shortcut; typing it into a field must not zoom the viewer.
    expect(useViewerStore.getState().zoom).toBe(zoomBefore);
  });

  it("documents every shortcut group it implements", async () => {
    const user = userEvent.setup();
    await renderApp();
    await user.keyboard("{F1}");
    const dialog = await screen.findByRole("dialog", { name: "Keyboard shortcuts" });
    for (const group of ["Viewer", "Queue", "Settings", "Application"]) {
      expect(within(dialog).getByRole("heading", { name: group })).toBeTruthy();
    }
  });
});

describe("compact layout", () => {
  it("becomes tabs below the breakpoint but keeps the export action visible", async () => {
    setWindowWidth(900);
    await renderApp();

    const tabs = screen.getByRole("tablist", { name: "Panels" });
    expect(within(tabs).getAllByRole("tab")).toHaveLength(3);
    // The brief allows a narrow window to hide panels; it never allows it to hide export.
    expect(screen.getByRole("button", { name: /Export…/ })).toBeTruthy();
  });

  it("switches the visible panel when a tab is chosen", async () => {
    const user = userEvent.setup();
    setWindowWidth(900);
    await renderApp();

    await user.click(screen.getByRole("tab", { name: "Settings" }));
    expect(useAppStore.getState().compactPanel).toBe("settings");
    expect(screen.getByRole("region", { name: "Export settings" })).toBeTruthy();
  });
});

describe("dialogs", () => {
  it("shows the live capability registry, engine by engine", async () => {
    const user = userEvent.setup();
    await renderApp();
    await user.click(screen.getByRole("button", { name: "About · Codec capabilities" }));

    const dialog = await screen.findByRole("dialog", { name: "About · Codec capabilities" });
    expect(within(dialog).getByRole("tab", { name: /Engines/ })).toBeTruthy();
    expect(within(dialog).getByText("Worker target")).toBeTruthy();
  });

  it("refuses to measure an approximate preview and explains why", async () => {
    const user = userEvent.setup();
    await renderApp();
    await user.click(screen.getByRole("button", { name: "Measured comparison" }));

    const dialog = await screen.findByRole("dialog", { name: "Measured comparison" });
    expect(within(dialog).getByRole("button", { name: "Measure" }).hasAttribute("disabled")).toBe(true);
  });

  it("blocks an export with an unusable naming template", async () => {
    const user = userEvent.setup();
    await renderApp();
    await waitFor(() => {
      expect(useQueueStore.getState().items.length).toBeGreaterThan(0);
    });
    await user.click(screen.getByRole("button", { name: /Export…/ }));

    const dialog = await screen.findByRole("dialog", { name: "Export" });
    const template = within(dialog).getByLabelText("Naming template");
    await user.clear(template);
    await user.type(template, "{{name}}?.{{ext}}");

    expect(
      within(dialog)
        .getAllByRole("button")
        .find((b) => /Export \d+ file/.test(b.textContent ?? ""))
        ?.hasAttribute("disabled"),
    ).toBe(true);
  });
});
