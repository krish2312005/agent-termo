import { execFileSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import {
  chmodSync, existsSync, mkdirSync, readFileSync, renameSync, symlinkSync, unlinkSync, writeFileSync,
} from "node:fs";
import { basename, dirname, isAbsolute, resolve } from "node:path";

const STATE_VERSION = 1;
const MAX_GIT_OUTPUT = 20 * 1024 * 1024;
const DEFAULT_COAUTHOR_NAME = "Agent-Termo";
const DEFAULT_COAUTHOR_EMAIL = "agent-termo@users.noreply.github.com";
const repositoryLocks = new Map<string, Promise<void>>();

async function withRepositoryLock<T>(root: string, operation: () => T | Promise<T>): Promise<T> {
  const previous = repositoryLocks.get(root) ?? Promise.resolve();
  let release!: () => void;
  const current = new Promise<void>((resolveLock) => { release = resolveLock; });
  repositoryLocks.set(root, current);
  await previous;
  try {
    return await operation();
  } finally {
    release();
    if (repositoryLocks.get(root) === current) repositoryLocks.delete(root);
  }
}

const GIT_ENV_KEYS = [
  "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_PREFIX",
  "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_CONFIG_PARAMETERS",
  "GIT_CONFIG_COUNT",
];

export interface AgitTask {
  repositoryRoot: string;
  sessionId: string;
  baseBranch: string;
  branch: string;
  startedAt: string;
  managed: true;
}

export interface AgitStartResult {
  managed: boolean;
  branch?: string;
  reason?: string;
  reused?: boolean;
  blocked?: boolean;
}

export interface AgitAgentWorktree {
  path: string;
  branch: string;
  parentBranch: string;
  agentId: string;
  agentName: string;
  task: string;
}

export interface AgitCommit {
  hash: string;
  shortHash: string;
  timestamp: string;
  subject: string;
  author: string;
  refs: string;
}

export interface AgitStateSnapshot {
  schemaVersion: number;
  commit: string;
  timestamp: string;
  kind: "main" | "agent" | "merge";
  sessionId: string;
  branch: string;
  prompt?: string;
  agentName?: string;
  agentId?: string;
  task?: string;
  status?: string;
  state: unknown;
}

function cleanGitEnvironment(extra: NodeJS.ProcessEnv = {}): NodeJS.ProcessEnv {
  const env = { ...process.env, ...extra };
  for (const key of GIT_ENV_KEYS) delete env[key];
  return env;
}

function gitOutput(cwd: string, args: string[]): string {
  try {
    return execFileSync("git", args, {
      cwd,
      env: cleanGitEnvironment(),
      encoding: "utf8",
      maxBuffer: MAX_GIT_OUTPUT,
      windowsHide: true,
      stdio: ["ignore", "pipe", "pipe"],
    });
  } catch (error) {
    const failure = error as { stderr?: Buffer | string; message?: string };
    const detail = String(failure.stderr ?? failure.message ?? "Git command failed").trim();
    throw new Error(detail.slice(0, 1_200));
  }
}

function git(cwd: string, args: string[]): string {
  return gitOutput(cwd, args).trimEnd();
}

function repositoryRoot(projectPath: string): string {
  try {
    return git(projectPath, ["rev-parse", "--show-toplevel"]);
  } catch {
    throw new Error("This directory is not inside a Git repository.");
  }
}

function agitDirectory(root: string): string {
  return resolve(root, ".agent-termo", "agit");
}

function activeRunPath(root: string): string {
  return resolve(agitDirectory(root), "active-run.json");
}

function stateDirectory(root: string): string {
  return resolve(agitDirectory(root), "state");
}

function readJson<T>(path: string): T | undefined {
  try {
    return JSON.parse(readFileSync(path, "utf8")) as T;
  } catch {
    return undefined;
  }
}

function writeJson(path: string, value: unknown): void {
  const directory = dirname(path);
  mkdirSync(directory, { recursive: true, mode: 0o700 });
  try { chmodSync(directory, 0o700); } catch { /* Best effort on platforms without POSIX modes. */ }
  const temporary = path + "." + randomUUID() + ".tmp";
  try {
    writeFileSync(temporary, JSON.stringify(value, null, 2) + "\n", { encoding: "utf8", mode: 0o600 });
    renameSync(temporary, path);
  } catch (error) {
    try { unlinkSync(temporary); } catch { /* Temporary file may not exist. */ }
    throw error;
  }
}

function slug(value: string, max = 40): string {
  return value.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, max) || "task";
}

function redactedString(value: string): string {
  return value
    .replace(/\b(?:nvapi-[a-z0-9_-]{12,}|sk-[a-z0-9_-]{12,}|gh[pousr]_[a-z0-9_]{20,}|github_pat_[a-z0-9_]{20,})\b/gi, "[REDACTED]")
    .replace(/\b(Bearer\s+)[a-z0-9._~+\/=-]+/gi, "$1[REDACTED]")
    .replace(/(\b(?:api[_-]?key|access[_-]?token|refresh[_-]?token|password|secret|authorization)\b\s*[:=]\s*)(["']?)[^\s"',;]+/gi, "$1[REDACTED]");
}

function redactState(value: unknown, key = ""): unknown {
  if (/^(?:apiKey|api_key|accessToken|refreshToken|password|secret|authorization)$/i.test(key)) return "[REDACTED]";
  if (typeof value === "string") return redactedString(value);
  if (Array.isArray(value)) return value.map((item) => redactState(item));
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value as Record<string, unknown>).map(([name, item]) => [
      name, redactState(item, name),
    ]));
  }
  return value;
}

function saveState(root: string, snapshot: Omit<AgitStateSnapshot, "schemaVersion" | "commit" | "timestamp">, hash: string): void {
  const state: AgitStateSnapshot = {
    schemaVersion: STATE_VERSION,
    commit: hash,
    timestamp: new Date().toISOString(),
    ...snapshot,
    state: redactState(snapshot.state),
    ...(snapshot.prompt ? { prompt: redactedString(snapshot.prompt) } : {}),
    ...(snapshot.task ? { task: redactedString(snapshot.task) } : {}),
  };
  writeJson(resolve(stateDirectory(root), hash + ".json"), state);
}

function safeCommitMessage(message: string): string {
  return redactedString(message.replace(/[\r\n]+/g, " ").trim()).slice(0, 180) || "Agent-Termo checkpoint";
}

function agitCoauthorTrailer(): string {
  const name = (process.env.AGENT_TERMO_COAUTHOR_NAME || DEFAULT_COAUTHOR_NAME).trim();
  const email = (process.env.AGENT_TERMO_COAUTHOR_EMAIL || DEFAULT_COAUTHOR_EMAIL).trim();
  if (!name || /[\r\n<>]/.test(name) || !/^[^\s<>@]+@[^\s<>@]+\.[^\s<>@]+$/.test(email)) {
    throw new Error("Invalid Agent-Termo co-author identity. Set AGENT_TERMO_COAUTHOR_NAME and AGENT_TERMO_COAUTHOR_EMAIL to a valid GitHub identity.");
  }
  return "Co-authored-by: " + name + " <" + email + ">";
}

function formatAgitCommitMessage(message: string): string {
  return safeCommitMessage(message) + "\n\n" + agitCoauthorTrailer();
}

function currentBranch(root: string): string {
  return git(root, ["branch", "--show-current"]);
}

function currentHead(root: string): string {
  return git(root, ["rev-parse", "HEAD"]);
}

function isClean(root: string): boolean {
  const changes = git(root, ["status", "--porcelain=v1", "--untracked-files=all"])
    .split(/\r?\n/).filter(Boolean);
  // Newly created files under .agent-termo are managed Agent-Termo data.
  // Exempt only untracked files; staged or modified tracked files still block isolation.
  return changes.every((line) =>
    /^\?\? \.agent-termo\//.test(line) ||
    /^\?\? (?:.*\/)?node_modules\/?$/.test(line),
  );
}

function repositoryCommonRoot(projectPath: string): string {
  const commonDirectory = git(projectPath, ["rev-parse", "--path-format=absolute", "--git-common-dir"]);
  return dirname(commonDirectory);
}

function readActiveTask(root: string): AgitTask | undefined {
  const task = readJson<AgitTask>(activeRunPath(root));
  if (!task?.managed || task.repositoryRoot !== root || !task.branch) return undefined;
  try {
    if (currentBranch(root) !== task.branch) return undefined;
  } catch {
    return undefined;
  }
  return task;
}

function stageWorkspace(root: string): void {
  git(root, [
    "add", "-A", "--", ".",
    ":(exclude).agent-termo/**",
    ":(exclude)**/.agent-termo/**",
    ":(exclude)node_modules",
    ":(exclude)**/node_modules/**",
    ":(exclude)**/.env",
    ":(exclude)**/.env.*",
    ":(exclude)**/*.pem",
    ":(exclude)**/*.key",
    ":(exclude)**/*.p12",
    ":(exclude)**/*.pfx",
    ":(exclude)**/id_rsa",
    ":(exclude)**/id_ed25519",
  ]);
  // Project skills are intentionally versionable; other .agent-termo data is runtime state.
  const skills = resolve(root, ".agent-termo", "skills");
  if (existsSync(skills)) {
    try { git(root, ["add", "-A", "--", ".agent-termo/skills"]); }
    catch { /* A project may explicitly ignore its local skills directory. */ }
  }
}

function stagedPaths(root: string): string {
  return git(root, ["diff", "--cached", "--name-only", "--"]);
}

function commitStaged(root: string, message: string): AgitCommit | undefined {
  if (!stagedPaths(root)) return undefined;
  // Preserve the developer's configured Git author; Agent-Termo is added as a co-author.
  git(root, ["commit", "--no-gpg-sign", "-m", formatAgitCommitMessage(message)]);
  const fields = git(root, ["show", "-s", "--format=%H%x1f%h%x1f%cI%x1f%s%x1f%an%x1f%D", "HEAD"]).split("\x1f");
  return {
    hash: fields[0] ?? currentHead(root),
    shortHash: fields[1] ?? currentHead(root).slice(0, 7),
    timestamp: fields[2] ?? new Date().toISOString(),
    subject: fields[3] ?? message,
    author: fields[4] ?? "Unknown author",
    refs: fields[5] ?? "",
  };
}

export function beginAgitTask(projectPath: string, prompt: string, sessionId: string, resumeExisting = false): AgitStartResult {
  let root: string;
  try {
    root = repositoryRoot(projectPath);
  } catch (error) {
    return { managed: false, reason: error instanceof Error ? error.message : String(error) };
  }

  const existing = readActiveTask(root);
  if (resumeExisting && existing?.sessionId === sessionId) {
    return { managed: true, branch: existing.branch, reused: true };
  }

  if (!isClean(root)) {
    return {
      managed: false,
      reason: "The working tree has uncommitted changes. Agent-Termo will leave them untouched and continue in the shared workspace; commit or stash them later to enable isolated Agit worktrees.",
    };
  }

  try {
    const baseBranch = currentBranch(root) || "HEAD";
    const head = currentHead(root);
    const branch = "agent/" + slug(prompt) + "-" + randomUUID().replace(/-/g, "").slice(0, 8);
    git(root, ["check-ref-format", "--branch", branch]);
    git(root, ["switch", "--create", branch, head]);
    const task: AgitTask = {
      repositoryRoot: root,
      sessionId,
      baseBranch,
      branch,
      startedAt: new Date().toISOString(),
      managed: true,
    };
    writeJson(activeRunPath(root), task);
    return { managed: true, branch };
  } catch (error) {
    return { managed: false, reason: error instanceof Error ? error.message : String(error), blocked: true };
  }
}

export function getActiveAgitTask(projectPath: string): AgitTask | undefined {
  try {
    return readActiveTask(repositoryRoot(projectPath));
  } catch {
    return undefined;
  }
}

function commitAgitWorkspaceUnlocked(
  root: string,
  message: string,
  state: unknown,
  kind: "main" | "merge" = "main",
): AgitCommit | undefined {
  const task = readActiveTask(root);
  if (!task) return undefined;
  stageWorkspace(root);
  const commit = commitStaged(root, "[MAIN] " + message);
  if (commit) {
    saveState(root, {
      kind,
      sessionId: task.sessionId,
      branch: task.branch,
      prompt: message,
      state,
    }, commit.hash);
  }
  return commit;
}

export async function commitAgitWorkspace(
  projectPath: string,
  message: string,
  state: unknown,
  kind: "main" | "merge" = "main",
): Promise<AgitCommit | undefined> {
  const root = repositoryRoot(projectPath);
  return withRepositoryLock(root, () => commitAgitWorkspaceUnlocked(root, message, state, kind));
}

function worktreePathFor(root: string, id: string): string {
  const key = createHash("sha256").update(root).digest("hex").slice(0, 12);
  return resolve(dirname(root), ".agent-termo-worktrees", basename(root), key, slug(id, 64));
}

export async function createAgitAgentWorktree(
  projectPath: string,
  agentName: string,
  taskText: string,
  agentId: string,
  parentState: unknown,
): Promise<AgitAgentWorktree | undefined> {
  const root = repositoryRoot(projectPath);
  return withRepositoryLock(root, () => {
    const task = readActiveTask(root);
    if (!task) return undefined;

    // Capture parent-agent work before creating a child from its current HEAD.
    commitAgitWorkspaceUnlocked(root, "Checkpoint before delegating to " + agentName, parentState);

    const branch = "agent/" + slug(agentName) + "-" + slug(agentId, 24);
    const worktree = worktreePathFor(root, agentId);
    if (existsSync(worktree)) throw new Error("Agit worktree path already exists: " + worktree);
    git(root, ["check-ref-format", "--branch", branch]);
    mkdirSync(dirname(worktree), { recursive: true });
    git(root, ["worktree", "add", "-b", branch, worktree, task.branch]);
    mkdirSync(resolve(worktree, ".agent-termo"), { recursive: true, mode: 0o700 });
    const dependencies = resolve(root, "node_modules");
    if (existsSync(dependencies)) {
      const target = resolve(worktree, "node_modules");
      try { symlinkSync(dependencies, target, process.platform === "win32" ? "junction" : "dir"); }
      catch { /* The agent can still install dependencies in its isolated worktree. */ }
    }

    return { path: worktree, branch, parentBranch: task.branch, agentId, agentName, task: taskText };
  });
}

export async function syncAgitAgentWorktree(worktree: AgitAgentWorktree): Promise<void> {
  const root = repositoryCommonRoot(worktree.path);
  await withRepositoryLock(root, () => {
    if (!isClean(worktree.path)) throw new Error("The agent worktree contains uncommitted changes before its next turn.");
    const parentHead = git(worktree.path, ["rev-parse", worktree.parentBranch]);
    const agentHead = currentHead(worktree.path);
    if (parentHead === agentHead) return;
    try {
      git(worktree.path, ["merge-base", "--is-ancestor", worktree.parentBranch, "HEAD"]);
      return;
    } catch {
      // The parent branch has advanced since this agent's previous turn.
    }
    git(worktree.path, [
      "merge", "-m",
      formatAgitCommitMessage("Merge parent task updates from " + worktree.parentBranch),
      worktree.parentBranch,
    ]);
  });
}

function snapshotForAgent(
  worktree: AgitAgentWorktree,
  sessionId: string,
  state: unknown,
): Omit<AgitStateSnapshot, "schemaVersion" | "commit" | "timestamp"> {
  return {
    kind: "agent",
    sessionId,
    branch: worktree.branch,
    agentName: worktree.agentName,
    agentId: worktree.agentId,
    task: worktree.task,
    state,
  };
}

export async function finishAgitAgentWorktree(
  projectPath: string,
  worktree: AgitAgentWorktree,
  sessionId: string,
  message: string,
  state: unknown,
  mergeIntoParent: boolean,
): Promise<{ commit?: AgitCommit; merged: boolean; message: string }> {
  const root = repositoryRoot(projectPath);
  return withRepositoryLock(root, () => {
    if (!existsSync(worktree.path)) throw new Error("Agit agent worktree no longer exists: " + worktree.path);
    stageWorkspace(worktree.path);
    const commit = commitStaged(worktree.path, "[AGENT:" + slug(worktree.agentName, 32) + "] " + message);
    if (commit) saveState(root, snapshotForAgent(worktree, sessionId, state), commit.hash);
    if (!mergeIntoParent) {
      return {
        commit,
        merged: false,
        message: commit
          ? "Agent changes were committed on " + worktree.branch + " and retained for inspection; they were not merged because the agent did not complete successfully."
          : "The agent worktree had no changes to commit.",
      };
    }

    if (!commit) return { merged: true, message: "The agent produced no new workspace changes; nothing needed merging." };

    // Preserve any main-agent changes before merging the isolated child branch.
    commitAgitWorkspaceUnlocked(root, "Checkpoint before merging " + worktree.agentName, state);
    try {
      git(root, [
        "merge", "--no-ff", "-m",
        formatAgitCommitMessage("Merge sub-agent " + worktree.agentName + " (" + worktree.branch + ")"),
        worktree.branch,
      ]);
    } catch (error) {
      try { git(root, ["merge", "--abort"]); } catch { /* There may be no merge in progress. */ }
      return {
        commit,
        merged: false,
        message: "Agent commit " + commit.shortHash + " is preserved on " + worktree.branch +
          " but could not be merged automatically: " + (error instanceof Error ? error.message : String(error)),
      };
    }

    const mergeHash = currentHead(root);
    saveState(root, {
      kind: "merge",
      sessionId,
      branch: worktree.parentBranch,
      agentName: worktree.agentName,
      agentId: worktree.agentId,
      task: "Merged agent contribution: " + worktree.task,
      state,
    }, mergeHash);

    return { commit, merged: true, message: "Merged " + commit.shortHash + " from " + worktree.branch + " into " + worktree.parentBranch + "." };
  });
}

function resolveCommit(root: string, value: string): string {
  const id = value.trim().replace(/^#/, "");
  if (!/^[0-9a-f]{7,40}$/i.test(id)) throw new Error("Provide a commit hash (7–40 hexadecimal characters).");
  return git(root, ["rev-parse", "--verify", id + "^{commit}"]);
}

export function listAgitHistory(projectPath: string, filter: "all" | "agents" | "main" = "all", limit = 100): AgitCommit[] {
  const root = repositoryRoot(projectPath);
  const count = Number.isFinite(limit) ? Math.trunc(limit) : 100;
  const boundedLimit = Math.max(1, Math.min(500, count));
  const output = git(root, [
    "log", "--all", "--topo-order", "--date-order",
    "--format=%H%x1f%h%x1f%cI%x1f%s%x1f%an%x1f%D", "-n", String(boundedLimit),
  ]);
  return output.split(/\r?\n/).filter(Boolean).map((line) => {
    const [hash = "", shortHash = "", timestamp = "", subject = "", author = "", refs = ""] = line.split("\x1f");
    return { hash, shortHash, timestamp, subject, author, refs };
  }).filter((commit) => filter === "all" ||
    (filter === "agents" ? /^\[AGENT:/i.test(commit.subject) : /^\[MAIN\]/i.test(commit.subject)));
}

export function loadAgitState(projectPath: string, commitId: string): AgitStateSnapshot | undefined {
  const root = repositoryRoot(projectPath);
  const hash = resolveCommit(root, commitId);
  const state = readJson<AgitStateSnapshot>(resolve(stateDirectory(root), hash + ".json"));
  return state?.schemaVersion === STATE_VERSION && state.commit === hash ? state : undefined;
}

export function diffAgitVersions(projectPath: string, fromId: string, toId: string): { fileDiff: string; stateDiff: string } {
  const root = repositoryRoot(projectPath);
  const from = resolveCommit(root, fromId);
  const to = resolveCommit(root, toId);
  const fileDiff = git(root, ["diff", "--no-ext-diff", "--no-color", from, to, "--"]) || "No file changes between these commits.";
  const before = loadAgitState(root, from);
  const after = loadAgitState(root, to);
  let stateDiff = "";
  if (!before && !after) {
    stateDiff = "Neither commit has an Agit agent-state snapshot.";
  } else {
    const beforeMessages = Array.isArray((before?.state as { messages?: unknown[] } | undefined)?.messages)
      ? (before!.state as { messages: unknown[] }).messages.length : undefined;
    const afterMessages = Array.isArray((after?.state as { messages?: unknown[] } | undefined)?.messages)
      ? (after!.state as { messages: unknown[] }).messages.length : undefined;
    stateDiff = [
      "Agent state:",
      "- Before: " + (before?.kind ?? "developer commit") + (beforeMessages === undefined ? "" : ", " + beforeMessages + " messages"),
      "- After: " + (after?.kind ?? "developer commit") + (afterMessages === undefined ? "" : ", " + afterMessages + " messages"),
      "- Session: " + (before?.sessionId ?? "(none)") + " → " + (after?.sessionId ?? "(none)"),
      "- Agent: " + (before?.agentName ?? "main") + " → " + (after?.agentName ?? "main"),
      "- Task: " + (before?.task ?? before?.prompt ?? "(not recorded)") + " → " + (after?.task ?? after?.prompt ?? "(not recorded)"),
    ].join("\n");
  }
  return { fileDiff, stateDiff };
}

function safeRepositoryPath(value: string): string {
  const path = value.trim().replace(/[\\/]+$/, "");
  if (!path || path.includes("\0") || isAbsolute(path)) throw new Error("Provide a relative path inside the historical project.");
  const normalized = path.replace(/\\/g, "/");
  const parts = normalized.split("/");
  const isProjectSkill = parts[0] === ".agent-termo" && parts[1] === "skills";
  if (
    parts.some((part) => !part || part === "." || part === "..") ||
    parts[0] === ".git" ||
    (parts[0] === ".agent-termo" && !isProjectSkill)
  ) {
    throw new Error("That path is not available for Agit inspection.");
  }
  return normalized;
}

export function showAgitFile(projectPath: string, commitId: string, filePath: string): string {
  const root = repositoryRoot(projectPath);
  const hash = resolveCommit(root, commitId);
  const path = safeRepositoryPath(filePath);
  try {
    return gitOutput(root, ["show", hash + ":" + path]);
  } catch (error) {
    throw new Error("Could not read " + path + " at " + hash.slice(0, 7) + ": " + (error instanceof Error ? error.message : String(error)));
  }
}

export function listAgitTree(projectPath: string, commitId: string, directory = ""): string[] {
  const root = repositoryRoot(projectPath);
  const hash = resolveCommit(root, commitId);
  const prefix = directory ? safeRepositoryPath(directory) + "/" : "";
  const args = ["ls-tree", "-r", "--name-only", hash];
  if (prefix) args.push("--", prefix);
  const output = git(root, args);
  return output.split(/\r?\n/).filter(Boolean);
}

export function checkoutAgitVersion(projectPath: string, commitId: string): { hash: string; state?: AgitStateSnapshot; branch: string } {
  const root = repositoryRoot(projectPath);
  const hash = resolveCommit(root, commitId);
  if (!isClean(root)) {
    throw new Error("Checkout refused because the working tree is not clean. Commit or preserve your current changes first.");
  }
  git(root, ["checkout", "--detach", hash]);
  const state = loadAgitState(root, hash);
  const branch = currentBranch(root) || "(detached HEAD)";
  return { hash, state, branch };
}

export function listAgitBranches(projectPath: string): string[] {
  const root = repositoryRoot(projectPath);
  return git(root, ["branch", "--all", "--no-color", "--verbose"]).split(/\r?\n/).filter(Boolean);
}

export function formatAgitState(state: AgitStateSnapshot): string {
  const raw = state.state as { messages?: Array<{ role?: string; content?: string }>; subAgents?: Array<{ agent?: string; status?: string }> };
  const messages = Array.isArray(raw?.messages) ? raw.messages : [];
  const agents = Array.isArray(raw?.subAgents) ? raw.subAgents : [];
  const lines = [
    "Historical agent state (inspection only — this does not resume a live agent):",
    "  Commit: " + state.commit.slice(0, 12),
    "  Kind: " + state.kind,
    "  Session: " + state.sessionId,
    "  Branch: " + state.branch,
    "  Prompt/task: " + (state.task ?? state.prompt ?? "(not recorded)"),
    "  Conversation messages: " + messages.length,
    "  Sub-agents: " + agents.length,
  ];
  for (const message of messages.slice(-12)) {
    lines.push("  " + String(message.role ?? "message").toUpperCase() + ": " +
      redactedString(String(message.content ?? "")).replace(/\s+/g, " ").slice(0, 180));
  }
  for (const agent of agents) lines.push("  Agent: " + (agent.agent ?? "unknown") + " · " + (agent.status ?? "unknown"));
  return lines.join("\n");
}
