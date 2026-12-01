import { execFileSync } from "node:child_process";
import {
  existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync,
} from "node:fs";
import { basename, join, resolve } from "node:path";
import { tmpdir } from "node:os";
import { afterEach, describe, expect, it } from "vitest";
import {
  beginAgitTask,
  checkoutAgitVersion,
  commitAgitWorkspace,
  createAgitAgentWorktree,
  diffAgitVersions,
  finishAgitAgentWorktree,
  listAgitHistory,
  listAgitTree,
  loadAgitState,
  showAgitFile,
} from "../../src/runtime/agit/index.js";

const repositories: string[] = [];

function runGit(cwd: string, args: string[]): string {
  return execFileSync("git", args, { cwd, encoding: "utf8" }).trim();
}

function createRepository(): { root: string; initial: string } {
  const root = mkdtempSync(join(tmpdir(), "agent-termo-agit-test-"));
  repositories.push(root);
  runGit(root, ["init", "-b", "main"]);
  runGit(root, ["config", "user.name", "Test Developer"]);
  runGit(root, ["config", "user.email", "test@example.com"]);
  mkdirSync(join(root, "src"));
  writeFileSync(join(root, ".gitignore"), [
    "node_modules/",
    ".agent-termo/",
    "!.agent-termo/",
    ".agent-termo/*",
    "!.agent-termo/skills/",
    "!.agent-termo/skills/**",
    "",
  ].join("\n"), "utf8");
  writeFileSync(join(root, "README.md"), "# Fixture\n", "utf8");
  runGit(root, ["add", "."]);
  runGit(root, ["commit", "-m", "Initial project"]);
  return { root, initial: runGit(root, ["rev-parse", "HEAD"]) };
}

afterEach(() => {
  for (const root of repositories.splice(0)) {
    rmSync(root, { recursive: true, force: true });
    rmSync(resolve(root, "..", ".agent-termo-worktrees", basename(root)), { recursive: true, force: true });
  }
});

describe("Agit Git-native history", () => {
  it("creates a task branch without moving the developer's base branch", async () => {
    const { root, initial } = createRepository();

    const result = beginAgitTask(root, "Implement login", "session-1234");

    expect(result.managed).toBe(true);
    expect(result.branch).toMatch(/^agent\/implement-login-/);
    expect(runGit(root, ["branch", "--show-current"])).toBe(result.branch);
    expect(runGit(root, ["rev-parse", "main"])).toBe(initial);

    writeFileSync(join(root, "src", "login.ts"), "export const login = true;\n", "utf8");
    mkdirSync(join(root, ".agent-termo", "skills", "demo"), { recursive: true });
    writeFileSync(join(root, ".agent-termo", "skills", "demo", "SKILL.md"), "# Demo skill\n", "utf8");
    const commit = await commitAgitWorkspace(root, "Implement login", {
      sessionId: "session-1234",
      messages: [{ role: "user", content: "Implement login" }],
    });

    expect(commit?.subject).toBe("[MAIN] Implement login");
    expect(runGit(root, ["show", "-s", "--format=%an", commit!.hash])).toBe("Test Developer");
    expect(runGit(root, ["show", "-s", "--format=%B", commit!.hash]))
      .toContain("Co-authored-by: Agent-Termo <agent-termo@users.noreply.github.com>");
    expect(showAgitFile(root, commit!.hash, "src/login.ts")).toBe("export const login = true;\n");
    expect(showAgitFile(root, commit!.hash, ".agent-termo/skills/demo/SKILL.md")).toBe("# Demo skill\n");
    expect(loadAgitState(root, commit!.hash)).toMatchObject({
      commit: commit!.hash,
      kind: "main",
      sessionId: "session-1234",
    });
    expect(runGit(root, ["rev-parse", "main"])).toBe(initial);
  });

  it("allows newly generated Agent-Termo skill files and preserves them for checkpointing", async () => {
    const { root } = createRepository();
    const skillFile = join(root, ".agent-termo", "skills", "generated-skill", "SKILL.md");
    mkdirSync(join(root, ".agent-termo", "skills", "generated-skill"), { recursive: true });
    writeFileSync(skillFile, "# Generated skill\n", "utf8");

    const started = beginAgitTask(root, "Use generated skill", "session-generated-skill");

    expect(started.managed).toBe(true);
    expect(existsSync(skillFile)).toBe(true);

    const commit = await commitAgitWorkspace(root, "Preserve generated skill", { messages: [] });
    expect(commit?.subject).toBe("[MAIN] Preserve generated skill");
    expect(showAgitFile(root, commit!.hash, ".agent-termo/skills/generated-skill/SKILL.md"))
      .toBe("# Generated skill\n");
  });

  it("continues in the shared workspace when tracked files are already modified", () => {
    const { root } = createRepository();
    const skillFile = join(root, ".agent-termo", "skills", "tracked-skill", "SKILL.md");
    mkdirSync(join(root, ".agent-termo", "skills", "tracked-skill"), { recursive: true });
    writeFileSync(skillFile, "# Original skill\\n", "utf8");
    runGit(root, ["add", ".agent-termo/skills/tracked-skill/SKILL.md"]);
    runGit(root, ["commit", "-m", "Add tracked skill"]);
    writeFileSync(skillFile, "# Modified skill\\n", "utf8");

    const result = beginAgitTask(root, "Use tracked skill", "session-tracked-skill");

    expect(result.managed).toBe(false);
    expect(result.blocked).toBeUndefined();
    expect(result.reason).toContain("shared workspace");
    expect(runGit(root, ["branch", "--show-current"])).toBe("main");
    expect(runGit(root, ["status", "--porcelain"])).toContain("M .agent-termo/skills/tracked-skill/SKILL.md");
    expect(readFileSync(skillFile, "utf8")).toBe("# Modified skill\\n");
  });

  it("uses the configured GitHub co-author identity", async () => {
    const { root } = createRepository();
    beginAgitTask(root, "Configure co-author", "session-coauthor");
    writeFileSync(join(root, "src", "coauthor.ts"), "export const coauthor = true;\n", "utf8");

    const previousName = process.env.AGENT_TERMO_COAUTHOR_NAME;
    const previousEmail = process.env.AGENT_TERMO_COAUTHOR_EMAIL;
    process.env.AGENT_TERMO_COAUTHOR_NAME = "Agent-Termo Bot";
    process.env.AGENT_TERMO_COAUTHOR_EMAIL = "123456+agent-termo[bot]@users.noreply.github.com";
    try {
      const commit = await commitAgitWorkspace(root, "Configure co-author", { messages: [] });
      expect(runGit(root, ["show", "-s", "--format=%B", commit!.hash]))
        .toContain("Co-authored-by: Agent-Termo Bot <123456+agent-termo[bot]@users.noreply.github.com>");
    } finally {
      if (previousName === undefined) delete process.env.AGENT_TERMO_COAUTHOR_NAME;
      else process.env.AGENT_TERMO_COAUTHOR_NAME = previousName;
      if (previousEmail === undefined) delete process.env.AGENT_TERMO_COAUTHOR_EMAIL;
      else process.env.AGENT_TERMO_COAUTHOR_EMAIL = previousEmail;
    }
  });

  it("isolates a sub-agent in a worktree, commits its work, and merges it into the task branch", async () => {
    const { root, initial } = createRepository();
    const started = beginAgitTask(root, "Implement payments", "session-5678");
    expect(started.managed).toBe(true);

    writeFileSync(join(root, "src", "main-work.ts"), "export const mainWork = true;\n", "utf8");
    const worktree = await createAgitAgentWorktree(root, "backend-expert", "Implement the payment API", "agent-1", {
      messages: [{ role: "user", content: "Implement payments" }],
    });
    expect(worktree).toBeDefined();
    expect(existsSync(join(root, "src", "main-work.ts"))).toBe(true);
    expect(existsSync(join(root, "src", "agent-work.ts"))).toBe(false);
    expect(runGit(worktree!.path, ["branch", "--show-current"])).toBe(worktree!.branch);

    writeFileSync(join(worktree!.path, "src", "agent-work.ts"), "export const agentWork = true;\n", "utf8");
    const result = await finishAgitAgentWorktree(root, worktree!, "session-5678", "Implement payment API", {
      messages: [{ role: "user", content: "Implement the payment API" }],
      subAgents: [{ agent: "backend-expert", status: "completed" }],
    }, true);

    expect(result.merged).toBe(true);
    expect(result.commit?.subject).toContain("[AGENT:backend-expert]");
    expect(runGit(root, ["show", "-s", "--format=%an", result.commit!.hash])).toBe("Test Developer");
    expect(runGit(root, ["show", "-s", "--format=%B", result.commit!.hash]))
      .toContain("Co-authored-by: Agent-Termo <agent-termo@users.noreply.github.com>");
    const mergeHash = runGit(root, ["rev-parse", "HEAD"]);
    expect(runGit(root, ["show", "-s", "--format=%B", mergeHash]))
      .toContain("Co-authored-by: Agent-Termo <agent-termo@users.noreply.github.com>");
    expect(readFileSync(join(root, "src", "agent-work.ts"), "utf8")).toBe("export const agentWork = true;\n");
    expect(runGit(root, ["rev-parse", "main"])).toBe(initial);
    expect(runGit(root, ["log", "--format=%s", "-n", "1"])).toContain("Merge");
    expect(loadAgitState(root, result.commit!.hash)).toMatchObject({
      kind: "agent",
      agentName: "backend-expert",
      task: "Implement the payment API",
    });
    expect(listAgitHistory(root, "agents").some((item) => item.hash === result.commit!.hash)).toBe(true);
  });

  it("treats a successful agent with no workspace changes as a completed no-op", async () => {
    const { root } = createRepository();
    beginAgitTask(root, "Inspect the project", "session-noop");
    const worktree = await createAgitAgentWorktree(root, "review-agent", "Inspect the project", "agent-noop", {});
    expect(worktree).toBeDefined();

    const result = await finishAgitAgentWorktree(root, worktree!, "session-noop", "Completed inspection", {
      status: "completed",
    }, true);

    expect(result.merged).toBe(true);
    expect(result.commit).toBeUndefined();
    expect(result.message).toContain("nothing needed merging");
  });

  it("keeps incomplete agent work on its own branch instead of merging it", async () => {
    const { root } = createRepository();
    beginAgitTask(root, "Implement search", "session-9012");
    const worktree = await createAgitAgentWorktree(root, "search-agent", "Implement search", "agent-2", {});
    expect(worktree).toBeDefined();
    mkdirSync(join(worktree!.path, "src"), { recursive: true });

    writeFileSync(join(worktree!.path, "src", "draft.ts"), "export const draft = true;\n", "utf8");
    const result = await finishAgitAgentWorktree(root, worktree!, "session-9012", "Partial search implementation", {
      status: "failed",
    }, false);

    expect(result.merged).toBe(false);
    expect(result.commit).toBeDefined();
    expect(existsSync(join(root, "src", "draft.ts"))).toBe(false);
    expect(showAgitFile(root, result.commit!.hash, "src/draft.ts")).toBe("export const draft = true;\n");
  });

  it("inspects complete historical folder contents and preserves exact file bytes", async () => {
    const { root } = createRepository();
    beginAgitTask(root, "Create config", "session-abcd");
    const fileContent = "first line  \nsecond line\n";
    writeFileSync(join(root, "src", "config.ts"), fileContent, "utf8");
    const commit = await commitAgitWorkspace(root, "Create config", { messages: [] });

    expect(showAgitFile(root, commit!.hash, "src/config.ts")).toBe(fileContent);
    expect(listAgitTree(root, commit!.hash, "src")).toContain("src/config.ts");
    expect(listAgitTree(root, commit!.hash)).toContain("README.md");
  });

  it("continues in the shared workspace without changing uncommitted developer work", () => {
    const { root, initial } = createRepository();
    const developerChanges = "# Uncommitted developer work\\n";
    writeFileSync(join(root, "README.md"), developerChanges, "utf8");

    const result = beginAgitTask(root, "Implement feature", "session-dirty");

    expect(result.managed).toBe(false);
    expect(result.blocked).toBeUndefined();
    expect(result.reason).toContain("shared workspace");
    expect(runGit(root, ["branch", "--show-current"])).toBe("main");
    expect(runGit(root, ["rev-parse", "HEAD"])).toBe(initial);
    expect(readFileSync(join(root, "README.md"), "utf8")).toBe(developerChanges);
  });

  it("compares file versions and checks out only when the current workspace is clean", async () => {
    const { root, initial } = createRepository();
    beginAgitTask(root, "Edit README", "session-checkout");
    writeFileSync(join(root, "README.md"), "# Updated\n", "utf8");
    const changed = await commitAgitWorkspace(root, "Update README", {
      messages: [{ role: "user", content: "Update README" }],
    });

    const diff = diffAgitVersions(root, initial, changed!.hash);
    expect(diff.fileDiff).toContain("+# Updated");
    expect(diff.stateDiff).toContain("After: main");

    writeFileSync(join(root, "README.md"), "# Uncommitted\n", "utf8");
    expect(() => checkoutAgitVersion(root, initial)).toThrow("working tree is not clean");

    runGit(root, ["checkout", "--", "README.md"]);
    const result = checkoutAgitVersion(root, initial);
    expect(result.hash).toBe(initial);
    expect(result.branch).toBe("(detached HEAD)");
    expect(readFileSync(join(root, "README.md"), "utf8")).toBe("# Fixture\n");
    expect(runGit(root, ["rev-parse", "main"])).toBe(initial);
  });
});
