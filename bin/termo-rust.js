#!/usr/bin/env node
import { existsSync } from "node:fs";
import { spawn } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = dirname(dirname(fileURLToPath(import.meta.url)));
const extension = process.platform === "win32" ? ".exe" : "";
const binary = join(
  root,
  "native",
  "termo-app",
  "bin",
  `termo-rust.${process.platform}-${process.arch}${extension}`,
);

if (!existsSync(binary)) {
  console.error(
    `Agent-Termo Rust runtime is not packaged for ${process.platform}-${process.arch}. ` +
      "Build it from the source repository with `bun run build` or use `agent-termo` for the full runtime.",
  );
  process.exit(1);
}

const child = spawn(binary, process.argv.slice(2), { stdio: "inherit" });
child.on("error", (error) => {
  console.error(`Could not start the Rust runtime: ${error.message}`);
  process.exitCode = 1;
});
child.on("exit", (code, signal) => {
  process.exitCode = code ?? (signal ? 1 : 0);
});