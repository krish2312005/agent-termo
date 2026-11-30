import { describe, expect, it } from "vitest";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { COLORS, GIT_GRAPH_COLORS, ROLES } from "../../src/ui/theme.js";

const srcDir = fileURLToPath(new URL("../../src/", import.meta.url));
const uiDir = join(srcDir, "ui");
const themeFile = join(uiDir, "theme.ts");
const gitDashboardFile = join(uiDir, "git-dashboard.tsx");
const readUi = (file: string): string => readFileSync(join(uiDir, file), "utf8");

/** Every file under src/, recursively (docs/tests are exempt). */
const walkSourceFiles = (dir: string): string[] => {
  const files: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) files.push(...walkSourceFiles(path));
    else files.push(path);
  }
  return files;
};

const sourceFiles = walkSourceFiles(srcDir);
const readLower = (file: string): string => readFileSync(file, "utf8").toLowerCase();

/** The 12 Carbon Forge hexes that must not return (Carbon Forge was reverted). */
const CARBON_FORGE_HEXES = [
  "#101512",
  "#19211D",
  "#27332C",
  "#E5EDE6",
  "#B5D98A",
  "#D69B69",
  "#83B9A2",
  "#E17D75",
  "#A5ACA6",
  "#858C87",
  "#293224",
  "#2F2521",
].map((hex) => hex.toLowerCase());

/** Copper/orange accent values must not remain in live source files. */
const COPPER_HEXES = ["#D99168", "#F0B38D", "#D7A27C", "#E2A078"].map((hex) => hex.toLowerCase());

/** Theme palette hexes; theme.ts is their only allowed source. */
const THEME_HEXES = [
  "#11100F",
  "#6D625A",
  "#00BF63",
  "#E6E1DC",
  "#8D857D",
  "#88827C",
  "#C9C1BA",
  "#D0C9C2",
  "#89827C",
  "#8F8982",
  "#8EAAA8",

  "#8FCB9B",
  "#8BB7D8",
  "#79B8D1",

  "#E47D76",
  "#FF5555",
  "#B7E4C7",
  "#17351F",
  "#F0B4AE",
  "#3A1D1D",
  "#BDB6AE",

  "#9CCB9C",
].map((hex) => hex.toLowerCase());

const EXPECTED_PALETTE = {
  background: "#11100F",
  border: "#6D625A",
  brand: "#00BF63",
  text: "#E6E1DC",
  muted: "#8D857D",
  dim: "#88827C",
  detail: "#C9C1BA",
  textAlt: "#D0C9C2",
  mutedHeader: "#89827C",
  mutedPicker: "#8F8982",
  mutedCompletion: "#8EAAA8",
  selection: "#00BF63",
  userSuccess: "#8FCB9B",
  info: "#8BB7D8",
  toolWaiting: "#79B8D1",
  running: "#00BF63",
  error: "#E47D76",
  permissionAuto: "#FF5555",
  diffAddText: "#B7E4C7",
  diffAddSurface: "#17351F",
  diffRemoveText: "#F0B4AE",
  diffRemoveSurface: "#3A1D1D",
  diffContextText: "#BDB6AE",
  markdownHeading2: "#00BF63",
  markdownRaw: "#9CCB9C",
} as const;

const EXPECTED_ROLES = {
  pageBackground: "#11100F",
  panelSurface: "#11100F",
  border: "#6D625A",
  selection: "#00BF63",
  brand: "#00BF63",
  tool: "#79B8D1",
  info: "#8BB7D8",
  approval: "#79B8D1",
  success: "#8FCB9B",
  error: "#E47D76",
  text: "#E6E1DC",
  mutedText: "#8D857D",
  dimText: "#88827C",
  detailText: "#C9C1BA",
  textAlt: "#D0C9C2",
  mutedHeader: "#89827C",
  mutedPicker: "#8F8982",
  mutedCompletion: "#8EAAA8",
  userLabel: "#8FCB9B",
  userText: "#8FCB9B",
  assistantLabel: "#6D625A",
  subagentLabel: "#00BF63",
  composerBorder: "#6D625A",
  permissionAsk: "#6D625A",
  permissionFiles: "#00BF63",
  permissionAuto: "#FF5555",
  statusIdle: "#8D857D",
  statusRunning: "#00BF63",
  statusWaiting: "#79B8D1",
  statusCompleted: "#8FCB9B",
  statusFailed: "#E47D76",
  statusStopped: "#88827C",
  diffAddText: "#B7E4C7",
  diffAddSurface: "#17351F",
  diffRemoveText: "#F0B4AE",
  diffRemoveSurface: "#3A1D1D",
  diffContextText: "#BDB6AE",
  markdownText: "#E6E1DC",
  markdownHeading1: "#00BF63",
  markdownHeading2: "#00BF63",
  markdownLink: "#79B8D1",
  markdownRaw: "#9CCB9C",
  markdownList: "#00BF63",
  pickerText: "#D0C9C2",
  pickerMuted: "#8F8982",
  completionText: "#8EAAA8",
  terminalCommand: "#8D857D",
  terminalHint: "#6D625A",
  terminalOutput: "#C9C1BA",
} as const;

const LIVE_UI_FILES = ["tui.tsx", "index.ts", "subagent-view.ts"];

describe("Emerald-accent palette", () => {
  it("exports exactly the 25 theme palette tokens", () => {
    expect(COLORS).toEqual(EXPECTED_PALETTE);
  });

  it("keeps Git graph lane colors visually distinct", () => {
    expect(GIT_GRAPH_COLORS).toEqual([
      ROLES.brand,
      ROLES.info,
      ROLES.tool,
      ROLES.success,
      ROLES.error,
      ROLES.mutedCompletion,
      ROLES.detailText,
    ]);
    expect(new Set(GIT_GRAPH_COLORS).size).toBe(GIT_GRAPH_COLORS.length);
  });

  it("does not resurrect the Carbon Forge token aliases", () => {
    for (const alias of ["accent", "copper", "teal", "textDim", "surface", "textMuted"]) {
      expect(COLORS, alias).not.toHaveProperty(alias);
    }
  });

  it("is the only source of warm palette hexes under src", () => {
    const theme = readLower(themeFile);
    for (const hex of THEME_HEXES) {
      expect(theme, `theme.ts missing ${hex}`).toContain(hex);
    }
    for (const file of sourceFiles.filter((path) => path !== themeFile)) {
      const content = readLower(file);
      for (const hex of THEME_HEXES) {
        expect(content, `${file} contains ${hex}`).not.toContain(hex);
      }
    }
  });

  it("removes all former copper accents from live source files", () => {
    for (const file of sourceFiles) {
      const content = readLower(file);
      for (const hex of COPPER_HEXES) {
        expect(content, `${file} contains former copper accent ${hex}`).not.toContain(hex);
      }
    }
  });

  it("uses semantic Warm Terminal roles and graph colors in the Git dashboard", () => {
    const dashboard = readFileSync(gitDashboardFile, "utf8");
    expect(dashboard).toContain('from "./theme.js"');
    expect(dashboard).toContain("GIT_GRAPH_COLORS");
    expect(dashboard).toContain("ROLES.pageBackground");
    expect(dashboard).not.toMatch(/#[0-9A-Fa-f]{3,8}\b/);
    for (const file of sourceFiles) {
      const content = readLower(file);
      for (const hex of CARBON_FORGE_HEXES) {
        expect(content, `${file} contains ${hex}`).not.toContain(hex);
      }
    }
  });
});

describe("Emerald-accent semantic roles", () => {
  it("maps every role to the exact restored palette value", () => {
    expect(ROLES).toEqual(EXPECTED_ROLES);
  });

  it("uses the emerald brand accent for selection and warm semantic roles", () => {
    expect(ROLES.selection).toBe("#00BF63");
    expect(ROLES.brand).toBe("#00BF63");
    expect(ROLES.selection).toBe(ROLES.brand);
    expect(ROLES.tool).toBe("#79B8D1");
    expect(ROLES.approval).toBe("#79B8D1");
    expect(ROLES.info).toBe("#8BB7D8");
  });

  it("restores the permission-colored composer border contract", () => {
    expect(ROLES.composerBorder).toBe("#6D625A");
    expect(ROLES.permissionAsk).toBe("#6D625A");
    expect(ROLES.permissionFiles).toBe("#00BF63");
    expect(ROLES.permissionAuto).toBe("#FF5555");
  });

  it("derives every role value from the palette", () => {
    const palette = new Set<string>(Object.values(COLORS));
    for (const [role, value] of Object.entries(ROLES)) {
      expect(palette.has(value), `${role} -> ${value}`).toBe(true);
    }
  });

  it("does not export the transitional Carbon Forge roles", () => {
    expect(ROLES).not.toHaveProperty("focus");
    expect(ROLES).not.toHaveProperty("subagent");
    expect(ROLES).not.toHaveProperty("composerBorderFocused");
  });
});

describe("live UI call sites", () => {
  it("contain no hex color literals (theme.ts is the only hex source)", () => {
    for (const file of LIVE_UI_FILES) {
      expect(readUi(file), file).not.toMatch(/#[0-9A-Fa-f]{3,8}\b/);
    }
  });

  it("uses the theme's emerald roles in the sub-agent monitor", () => {
    const subagent = readUi("subagent-view.ts");
    expect(subagent).toContain("import { ROLES } from './theme.js'");
    for (const role of ["brand", "selection", "statusRunning", "statusCompleted", "statusFailed"]) {
      expect(subagent).toContain(`ROLES.${role}`);
    }
    const fallback = readUi("index.ts");
    expect(fallback).toContain('import { ROLES } from "./theme.js"');
    expect(fallback).toContain("c.hex(ROLES.brand)");
    expect(fallback).not.toContain("c.magenta");
    expect(fallback).toContain("c.dim");
  });

  it("restore the permission-colored composer border", () => {
    const tui = readUi("tui.tsx");
    expect(tui).toContain("export function permissionBarColor");
    expect(tui).toContain("inputActive() ? permissionBarColor(screen().permissionMode) : ROLES.composerBorder");
    expect(tui).not.toContain("composerFocused");
    expect(tui).not.toContain("composerBorderFocused");
  });

  it("maps every transcript UiKind to a semantic role", () => {
    const tui = readUi("tui.tsx");
    for (const mapping of [
      "user: ROLES.userText",
      "assistant: ROLES.text",
      "tool: ROLES.tool",
      "info: ROLES.info",
      "success: ROLES.success",
      "error: ROLES.error",
      "dim: ROLES.dimText",
      "markdown: ROLES.markdownText",
      '"diff-add": ROLES.diffAddText',
      '"diff-remove": ROLES.diffRemoveText',
      '"diff-context": ROLES.diffContextText',
    ]) {
      expect(tui, mapping).toContain(mapping);
    }
  });

  it("styles markdown scopes from theme roles", () => {
    const tui = readUi("tui.tsx");
    for (const mapping of [
      "RGBA.fromHex(ROLES.markdownHeading1)",
      "RGBA.fromHex(ROLES.markdownHeading2)",
      "RGBA.fromHex(ROLES.markdownLink)",
      "RGBA.fromHex(ROLES.markdownRaw)",
      "RGBA.fromHex(ROLES.markdownList)",
    ]) {
      expect(tui, mapping).toContain(mapping);
    }
  });
});
