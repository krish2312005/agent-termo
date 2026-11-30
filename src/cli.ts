#!/usr/bin/env bun
import "@opentui/solid/preload";
// =============================================================================
// CLI Entry Point — Agent-Termo
// =============================================================================

import { Command } from 'commander';
import { resolve } from 'node:path';
import { runRepl } from './main.js';
import { installTerminalTitle } from './ui/terminal-title.js';
import { getConfig, saveNimApiKey } from './utils/config.js';
import { ensureAgentFolder } from './runtime/agent-folder.js';
import {
  loadMcpServerConfigs,
  saveMcpServerConfig,
  removeMcpServerConfig,
  setMcpServerEnabled,
  testMcpServer,
  type McpServerConfig,
  type McpConfigScope,
} from './runtime/mcp.js';
import pkg from '../package.json' with { type: 'json' };
import {
  checkoutAgitVersion,
  diffAgitVersions,
  formatAgitState,
  getActiveAgitTask,
  listAgitBranches,
  listAgitHistory,
  listAgitTree,
  showAgitFile,
} from './runtime/agit/index.js';

const program = new Command();

async function promptForApiKey(): Promise<string> {
  const input = process.stdin;
  const output = process.stdout;

  if (!input.isTTY || typeof input.setRawMode !== 'function') {
    throw new Error(
      'NVIDIA NIM API key is missing. Run Agent-Termo in an interactive terminal or set NIM_API_KEY before starting.',
    );
  }

  console.log('An NVIDIA NIM API key is required to start Agent-Termo.');
  console.log('Get your key at https://build.nvidia.com/');
  output.write('Enter your API key (input hidden): ');

  return new Promise((resolve, reject) => {
    let apiKey = '';
    let previousWasCarriageReturn = false;

    const restoreTerminal = () => {
      input.off('data', onData);
      input.setRawMode(false);
      input.pause();
      output.write('\n');
    };

    const onData = (data: Buffer) => {
      for (const char of data.toString('utf-8')) {
        if (char === '\n' && previousWasCarriageReturn) {
          previousWasCarriageReturn = false;
          continue;
        }
        previousWasCarriageReturn = char === '\r';

        if (char === '\u0003' || char === '\u0004') {
          restoreTerminal();
          reject(new Error('API key setup cancelled.'));
          return;
        }

        if (char === '\r' || char === '\n') {
          restoreTerminal();
          resolve(apiKey.trim());
          return;
        }

        if (char === '\u007f' || char === '\b') {
          apiKey = apiKey.slice(0, -1);
        } else if (char >= ' ') {
          apiKey += char;
        }
      }
    };

    input.setRawMode(true);
    input.resume();
    input.on('data', onData);
  });
}

async function startAgent(
	project: string,
	options: { apiKey?: string; model?: string; debug?: boolean; autoApprove?: boolean },
): Promise<void> {
  // Brand the terminal/tab title before the API-key prompt; runRepl repeats the
  // (idempotent) install so direct callers are covered too.
  installTerminalTitle();
  // Load the selected project's .env before checking for the API key.
  // This matters when the global CLI is launched from a different directory.
  getConfig(project);

  // Apply CLI overrides to env before main initializes.
  if (options.apiKey) process.env.NIM_API_KEY = options.apiKey;
  if (options.model) process.env.NIM_MODEL = options.model;
	if (options.debug) process.env.LOG_LEVEL = 'debug';
	if (options.autoApprove) {
		process.env.AGENT_TERMO_PERMISSION_MODE = 'auto';
		process.env.AGENT_TERMO_AUTO_APPROVE = '1';
	}

  const hasProviderKey = [
    'NIM_API_KEY', 'AGENT_TERMO_API_KEY', 'OPENAI_API_KEY', 'ANTHROPIC_API_KEY',
    'OPENROUTER_API_KEY', 'GOOGLE_API_KEY', 'GEMINI_API_KEY', 'DEEPSEEK_API_KEY',
    'GROQ_API_KEY', 'MISTRAL_API_KEY', 'XAI_API_KEY', 'TOGETHER_API_KEY',
    'FIREWORKS_API_KEY', 'CEREBRAS_API_KEY',
  ].some((name) => Boolean(process.env[name]?.trim()));

  if (!hasProviderKey && process.stdin.isTTY && typeof process.stdin.setRawMode === 'function') {
    const apiKey = await promptForApiKey();
    if (apiKey) {
      saveNimApiKey(apiKey);
      process.env.NIM_API_KEY = apiKey;
      console.log('NVIDIA NIM API key saved. Agent-Termo will remember it for future sessions.');
    } else {
      console.log('No API key entered. Start Agent-Termo and run /providers to configure OpenAI, Claude, OpenRouter, and other providers.');
    }
  } else if (!hasProviderKey) {
    console.log('No API key detected. Start Agent-Termo and run /providers to configure an API provider.');
  }

  console.log(`Starting Agent-Termo in: ${project}`);
  await runRepl(project);
}

program
  .name('agent-termo')
  .description('Terminal AI coding agent with multiple model API providers')
	.version(pkg.version)
  .argument('[project]', 'Project directory to operate in', process.cwd())
  .option('-k, --api-key <key>', 'Nvidia NIM API key')
  .option('-m, --model <model>', 'Model name to use')
	.option('--debug', 'Enable debug logging')
	.option('-y, --yes, --auto-approve', 'Automatically apply file changes without asking')
	.action(async (project: string, options: { apiKey?: string; model?: string; debug?: boolean; autoApprove?: boolean }) => {
    await startAgent(project, options);
  });

program
  .command('init')
  .description('Initialize Agent-Termo in a project directory')
  .argument('[dir]', 'Directory to initialize', '.')
  .action(async (dir: string) => {
    const { mkdirSync } = await import('node:fs');
    const { resolve } = await import('node:path');

    const dirsToCreate = [resolve(dir, 'src')];
    for (const d of dirsToCreate) {
      mkdirSync(d, { recursive: true });
    }
		const agentFolder = ensureAgentFolder(resolve(dir));

    console.log(`\n✓ Initialized Agent-Termo in ${resolve(dir)}`);
		console.log(`  Created: docs/MEMORY.md, docs/TIMELINE.md, .agent-termo/ (agents: ${agentFolder.copiedAgents}, commands: ${agentFolder.copiedCommands})`);
    console.log('  Configure an API provider on first launch with /providers.');
  });


const mcp = program.command('mcp').description('Manage Model Context Protocol servers');

mcp.command('list')
  .description('List configured MCP servers')
  .action(() => {
    const servers = loadMcpServerConfigs(process.cwd());
    const entries = Object.entries(servers);
    if (entries.length === 0) {
      console.log('No MCP servers configured. Use "agent-termo mcp add --help" to add one.');
      return;
    }
    for (const [name, config] of entries) {
      const transport = config.url ? 'http' : 'stdio';
      console.log((config.disabled ? '[disabled] ' : '[enabled] ') + name + ' (' + transport + ')');
    }
  });

mcp.command('add <name>')
  .description('Add or update an MCP server in project or user configuration')
  .option('--command <command>', 'Command to launch a stdio MCP server')
  .option('--args <json>', 'JSON array of command arguments')
  .option('--env <json>', 'JSON object of stdio environment variables')
  .option('--cwd <directory>', 'Working directory for a stdio server')
  .option('--url <url>', 'Streamable HTTP MCP endpoint')
  .option('--headers <json>', 'JSON object of HTTP headers')
  .option('--global', 'Save to user-level configuration instead of this project')
  .action((name: string, options: {
    command?: string; args?: string; env?: string; cwd?: string;
    url?: string; headers?: string; global?: boolean;
  }) => {
    if (Boolean(options.command) === Boolean(options.url)) {
      throw new Error('Provide exactly one of --command (stdio) or --url (Streamable HTTP).');
    }
    const parseJson = <T>(value: string | undefined, label: string): T | undefined => {
      if (!value) return undefined;
      try { return JSON.parse(value) as T; }
      catch { throw new Error('Invalid JSON for ' + label + '.'); }
    };
    const args = parseJson<unknown>(options.args, '--args');
    const env = parseJson<unknown>(options.env, '--env');
    const headers = parseJson<unknown>(options.headers, '--headers');
    if (args !== undefined && (!Array.isArray(args) || !args.every((value) => typeof value === 'string'))) {
      throw new Error('--args must be a JSON array of strings.');
    }
    const isStringRecord = (value: unknown): value is Record<string, string> =>
      Boolean(value) && typeof value === 'object' && !Array.isArray(value) &&
      Object.values(value as Record<string, unknown>).every((item) => typeof item === 'string');
    if (env !== undefined && !isStringRecord(env)) throw new Error('--env must be a JSON object of strings.');
    if (headers !== undefined && !isStringRecord(headers)) throw new Error('--headers must be a JSON object of strings.');
    const config: McpServerConfig = options.url
      ? { url: options.url, headers: headers as Record<string, string> | undefined }
      : {
          command: options.command,
          args: args as string[] | undefined,
          env: env as Record<string, string> | undefined,
          cwd: options.cwd,
        };
    const scope: McpConfigScope = options.global ? 'user' : 'project';
    saveMcpServerConfig(process.cwd(), name, config, scope);
    console.log('Saved MCP server "' + name + '" to ' + scope + ' configuration.');
  });

mcp.command('remove <name>')
  .description('Remove a configured MCP server')
  .option('--global', 'Remove from user-level configuration')
  .action((name: string, options: { global?: boolean }) => {
    const scope: McpConfigScope = options.global ? 'user' : 'project';
    removeMcpServerConfig(process.cwd(), name, scope);
    console.log('Removed MCP server "' + name + '" from ' + scope + ' configuration.');
  });

for (const action of ['enable', 'disable'] as const) {
  mcp.command(action + ' <name>')
    .description((action === 'enable' ? 'Enable' : 'Disable') + ' a configured MCP server')
    .option('--global', 'Change user-level configuration')
    .action((name: string, options: { global?: boolean }) => {
      const scope: McpConfigScope = options.global ? 'user' : 'project';
      setMcpServerEnabled(process.cwd(), name, action === 'enable', scope);
      console.log((action === 'enable' ? 'Enabled ' : 'Disabled ') + 'MCP server "' + name + '".');
    });
}

mcp.command('test <name>')
  .description('Connect to an MCP server and list its tools')
  .action(async (name: string) => {
    const tools = await testMcpServer(process.cwd(), name);
    console.log('Connected to "' + name + '". Discovered ' + tools.length + ' tools:');
    for (const tool of tools) console.log('  - ' + tool);
  });


const agitProject = (value?: string): string => resolve(value || process.cwd());

program.command('log')
  .description('Show developer and Agent-Termo commit history')
  .argument('[project]', 'Project directory', process.cwd())
  .option('--agents', 'Show only sub-agent commits')
  .option('--main', 'Show only main-agent commits')
  .option('-n, --limit <count>', 'Maximum number of commits', '100')
  .action((project: string, options: { agents?: boolean; main?: boolean; limit: string }) => {
    if (options.agents && options.main) throw new Error('Choose either --agents or --main, not both.');
    const filter = options.agents ? 'agents' : options.main ? 'main' : 'all';
    const commits = listAgitHistory(agitProject(project), filter, Number(options.limit));
    if (commits.length === 0) {
      console.log('No matching commits found.');
      return;
    }
    console.log('\nAGIT HISTORY\n');
    for (const commit of commits) {
      console.log(commit.shortHash + '  ' + commit.timestamp.replace('T', ' ').replace('Z', '') + '  ' + commit.subject);
    }
  });

program.command('diff <from> <to>')
  .description('Compare files and agent state between two commits')
  .argument('[project]', 'Project directory', process.cwd())
  .action((from: string, to: string, project: string) => {
    const result = diffAgitVersions(agitProject(project), from, to);
    console.log('\nFILE DIFF\n' + result.fileDiff + '\n\n' + result.stateDiff);
  });

program.command('show <commit> <path>')
  .description('Show a historical file without changing the workspace')
  .argument('[project]', 'Project directory', process.cwd())
  .action((commit: string, path: string, project: string) => {
    process.stdout.write(showAgitFile(agitProject(project), commit, path));
  });

program.command('tree <commit>')
  .description('List the complete tracked file tree at a commit')
  .argument('[directory]', 'Limit the listing to a directory')
  .argument('[project]', 'Project directory', process.cwd())
  .action((commit: string, directory: string | undefined, project: string) => {
    const files = listAgitTree(agitProject(project), commit, directory);
    if (files.length === 0) console.log('(no tracked files)');
    else for (const file of files) console.log(file);
  });

program.command('ls <commit> <directory>')
  .description('List historical files under a directory')
  .argument('[project]', 'Project directory', process.cwd())
  .action((commit: string, directory: string, project: string) => {
    const files = listAgitTree(agitProject(project), commit, directory);
    if (files.length === 0) console.log('(empty directory or no tracked files)');
    else for (const file of files) console.log(file);
  });

program.command('checkout <commit>')
  .description('Restore the workspace to a commit and display its saved agent state')
  .argument('[project]', 'Project directory', process.cwd())
  .action((commit: string, project: string) => {
    const result = checkoutAgitVersion(agitProject(project), commit);
    console.log('\nWorkspace checked out at ' + result.hash.slice(0, 12) + ' (' + result.branch + ').');
    if (result.state) console.log('\n' + formatAgitState(result.state));
    else console.log('\nThis commit has no Agit agent-state snapshot.');
    console.log('\nThis is historical inspection only. No live agent was resumed.');
  });

program.command('branches')
  .description('List local and remote Git branches')
  .argument('[project]', 'Project directory', process.cwd())
  .action((project: string) => {
    const branches = listAgitBranches(agitProject(project));
    if (branches.length === 0) console.log('No branches found.');
    else for (const branch of branches) console.log(branch);
  });

program.command('status')
  .description('Show the current Agit-managed task branch')
  .argument('[project]', 'Project directory', process.cwd())
  .action((project: string) => {
    const task = getActiveAgitTask(agitProject(project));
    if (!task) console.log('No active Agit-managed task branch. Start an agent task from a clean Git working tree.');
    else {
      console.log('Agit task branch: ' + task.branch);
      console.log('Base branch: ' + task.baseBranch);
      console.log('Started: ' + task.startedAt);
      console.log('Session: ' + task.sessionId);
    }
  });

async function main() {
  // Run REPL mode directly when no command or options are supplied.
  const args = process.argv.slice(2);
  if (args.length === 0) {
    await startAgent(process.cwd(), {});
    return;
  }

  await program.parseAsync(process.argv);
}

main().catch((err) => {
  console.error(`\nFatal error: ${err instanceof Error ? err.message : err}`);
  process.exit(1);
});
