import solidPlugin from "@opentui/solid/bun-plugin";
import { copy } from "fs-extra";
import { copyFileSync, mkdirSync, rmSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { homedir } from "node:os";
import { join } from "node:path";

// Remove stale output so every package contains only files from this build.
rmSync("dist", { recursive: true, force: true });

// Build the real CLI entry point. The Solid plugin compiles TSX to OpenTUI
// renderables; packages stay external so Bun loads the matching native core.
const result = await Bun.build({
  entrypoints: ["src/cli.ts"],
  outdir: "dist",
  target: "bun",
  format: "esm",
  sourcemap: "external",
  minify: !process.env.DEV,
  packages: "external",
  external: ["fsevents"],
  plugins: [solidPlugin],
});

if (!result.success) {
  for (const log of result.logs) console.error(log);
  throw new Error("Agent-Termo build failed.");
}

// Build the optional in-process Rust core when Cargo is available. The
// TypeScript implementation remains the portable fallback without Rust.
const cargoPath = join(homedir(), ".cargo", "bin", process.platform === "win32" ? "cargo.exe" : "cargo");
const cargo = spawnSync(process.env.CARGO ?? cargoPath, ["build", "--release", "--locked", "--manifest-path", "native/termo-core/Cargo.toml"], {
  encoding: "utf8",
});
if (cargo.error?.code === "ENOENT") {
  console.warn("Rust core skipped: Cargo is not installed; using the TypeScript fallback.");
} else if (cargo.status !== 0) {
  process.stderr.write(cargo.stderr ?? "");
  throw new Error("Agent-Termo Rust core build failed.");
} else {
  const library = process.platform === "darwin"
    ? "libtermo_core.dylib"
    : process.platform === "win32" ? "termo_core.dll" : "libtermo_core.so";
  const nativeDirectory = join("native", "termo-core");
  const destination = join(nativeDirectory, `termo_core.${process.platform}-${process.arch}.node`);
  mkdirSync(nativeDirectory, { recursive: true });
  copyFileSync(join(nativeDirectory, "target", "release", library), destination);
  console.log(`Rust core built: ${destination}`);
}

await copy("src/runtime/defaults", "dist/.agent-termo-defaults");
console.log("Build complete: dist/cli.js");
