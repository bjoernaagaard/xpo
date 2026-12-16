// Gap: generates Fumadocs MDX pages directly from the compiled xpo CLI/MCP outputs; Fumadocs has no built-in Rust CLI/MCP doc generator.
// Upstream: https://github.com/fuma-nama/fumadocs
import assert from 'node:assert/strict';
import { packageVersion } from './check-version.mjs';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const websiteDir = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const repoDir = resolve(websiteDir, '..');
const docsDir = join(websiteDir, 'content', 'docs');
const refDir = join(docsDir, 'reference');

const AST_CHECKS = {
  'data-prep': [
    ['sentinel-or-zero-imputation', 'blocking', 'Replacing missing values with 0 or sentinel constants distorts distributions'],
    ['unscoped-drop-duplicates', 'warning', 'drop_duplicates() without subset= drops rows silently across all columns'],
  ],
  'time-series': [
    ['future-shift-leakage', 'blocking', '.shift(-k) pulls future observations into current training features'],
    ['random-temporal-split', 'blocking', 'train_test_split without shuffle=False leaks future timestamps into training'],
    ['centered-rolling-leakage', 'blocking', '.rolling(..., center=True) reads future rows into current window'],
  ],
  'feature-engineering': [
    ['fit-transform-before-split', 'blocking', 'Fitting scalers or encoders before splitting leaks validation distribution'],
    ['unscaled-distance-model', 'warning', 'Distance or linear models without feature scaling skew weights and margins'],
  ],
  modeling: [
    ['unseeded-randomness', 'warning', 'Estimator or splitter missing random_state breaks reproducible validation'],
    ['accuracy-on-imbalanced', 'warning', 'accuracy_score hides minority-class failures on imbalanced targets'],
  ],
  'math-opt': [
    ['unchecked-solver-status', 'blocking', 'Reading solution values without verifying optimal/feasible solver status'],
    ['huge-big-m-constant', 'warning', 'Overly large Big-M constants cause numerical instability and weak relaxations'],
  ],
  dspy: [
    ['unsplit-teleprompter', 'blocking', 'Compiling a DSPy optimizer on the full dataset without a held-out dev/test split'],
  ],
};

const WORKFLOW_PLAYBOOKS = {
  'data-prep': ['feature-representation'],
  'time-series': ['nixtla-forecasting'],
  'feature-engineering': ['feature-module', 'feature-representation'],
  modeling: ['modeling', 'model-explanation'],
  'math-opt': ['math-opt'],
  dspy: ['dspy-program'],
};

function resolveBinary() {
  const messages = execFileSync('cargo', [
    'build', '--locked', '--quiet', '--bin', 'xpo', '--message-format=json-render-diagnostics',
  ], { cwd: repoDir, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], maxBuffer: 64 * 1024 * 1024 });
  for (const line of messages.trim().split('\n')) {
    const artifact = JSON.parse(line);
    if (artifact.reason === 'compiler-artifact' && artifact.target.name === 'xpo' && artifact.executable) {
      return artifact.executable;
    }
  }
  throw new Error('Cargo reported no xpo executable');
}

function runXpo(bin, args) {
  return execFileSync(bin, args, {
    cwd: repoDir,
    encoding: 'utf8',
    env: { ...process.env, COLUMNS: '100', NO_COLOR: '1' },
    maxBuffer: 32 * 1024 * 1024,
  });
}

function escCell(val) {
  return String(val ?? '')
    .replaceAll('\r\n', ' ')
    .replaceAll('\n', ' ')
    .replaceAll('|', '\\|')
    .trim();
}

function writePage(relPath, frontmatter, body) {
  const full = join(refDir, relPath);
  mkdirSync(dirname(full), { recursive: true });
  const fm = Object.entries(frontmatter)
    .filter(([, v]) => v !== undefined)
    .map(([k, v]) => `${k}: ${JSON.stringify(String(v))}`)
    .join('\n');
  writeFileSync(full, `---\n${fm}\n---\n\n${body.trim()}\n`);
}

function writeMeta(relDir, title, pages) {
  const full = join(refDir, relDir, 'meta.json');
  mkdirSync(dirname(full), { recursive: true });
  writeFileSync(full, `${JSON.stringify({ title, pages }, null, 2)}\n`);
}

function introspectMcp(bin, playbookSlugs) {
  const tempRoot = mkdtempSync(join(tmpdir(), 'xpo-docs-mcp-'));
  try {
    const meta = {
      'io.modelcontextprotocol/protocolVersion': '2026-07-28',
      'io.modelcontextprotocol/clientInfo': { name: 'xpo-docs-gen', version: '1.0' },
      'io.modelcontextprotocol/clientCapabilities': {
        elicitation: { form: {} },
        extensions: { 'io.modelcontextprotocol/tasks': {} },
      },
    };
    const requests = [
      { id: 1, method: 'server/discover', params: { _meta: meta } },
      { id: 2, method: 'tools/list', params: { _meta: meta } },
      { id: 3, method: 'resources/list', params: { _meta: meta } },
      { id: 4, method: 'resources/templates/list', params: { _meta: meta } },
      { id: 5, method: 'prompts/list', params: { _meta: meta } },
    ];
    let nextId = 10;
    const pbIdMap = new Map();
    for (const slug of playbookSlugs) {
      const id = nextId++;
      pbIdMap.set(slug, id);
      requests.push({
        id,
        method: 'resources/read',
        params: { uri: `xpo://playbooks/${slug}`, _meta: meta },
      });
    }
    const input = requests.map((r) => JSON.stringify({ jsonrpc: '2.0', ...r })).join('\n') + '\n';
    const proc = spawnSync(bin, ['mcp', '--root', tempRoot], {
      cwd: repoDir,
      input,
      encoding: 'utf8',
      maxBuffer: 16 * 1024 * 1024,
    });
    if (proc.status !== 0) {
      throw new Error(`xpo mcp introspection failed (rc=${proc.status}): ${proc.stderr}`);
    }
    const byId = new Map();
    for (const line of proc.stdout.split('\n')) {
      if (!line.trim()) continue;
      const msg = JSON.parse(line);
      if (msg.id !== undefined) byId.set(msg.id, msg.result);
    }
    const playbookBodies = {};
    for (const [slug, id] of pbIdMap) {
      playbookBodies[slug] = byId.get(id)?.contents?.[0]?.text ?? '';
    }
    assert.equal(byId.get(1)?._meta?.['io.modelcontextprotocol/serverInfo']?.version, version, 'MCP server version');
    return {
      discover: byId.get(1),
      tools: byId.get(2)?.tools ?? [],
      resources: byId.get(3)?.resources ?? [],
      templates: byId.get(4)?.resourceTemplates ?? [],
      prompts: byId.get(5)?.prompts ?? [],
      playbookBodies,
    };
  } finally {
    rmSync(tempRoot, { recursive: true, force: true });
  }
}

function generateWorkflows(catalog) {
  const workflows = catalog.workflows ?? [];
  const rows = workflows.map((w) => {
    const astCount = (AST_CHECKS[w.slug] ?? []).length;
    return `| [\`${w.slug}\`](/reference/workflows/${w.slug}/) | ${w.facts.length} | ${w.questions.length} | ${astCount} | \`${escCell(w.facts_script ?? '')}\` |`;
  });
  writePage(
    'workflows/index.md',
    {
      title: 'Workflow Catalog',
      description: `All ${workflows.length} embedded analysis workflows in xpo with facts, checklist questions, and Python AST checks.`,
      editUrl: 'https://git.cafe/dynd/xpo/blob/main/catalog/',
    },
    `Inspect any workflow catalog from the CLI with \`xpo catalog <workflow> --format json\` or via MCP resource \`xpo://workflows/{workflow}\`.

| Workflow | Facts | Checklist questions | AST checks | Facts extractor |
| --- | ---: | ---: | ---: | --- |
${rows.join('\n')}
`,
  );

  for (const w of workflows) {
    const astRows = (AST_CHECKS[w.slug] ?? []).map(
      ([kind, sev, desc]) => `| \`${kind}\` | \`${sev}\` | ${escCell(desc)} |`,
    );
    const factRows = (w.facts ?? []).map(
      (f) => `| \`${f.id}\` | ${escCell(f.text ?? '')} | ${escCell(f.how ?? '')} |`,
    );
    const qRows = (w.questions ?? []).map(
      (q) => `| \`${q.id}\` | ${escCell(q.title ?? q.question ?? q.text ?? '')} | ${escCell(q.why ?? '')} |`,
    );
    const pkgRows = (w.packages ?? []).map(
      (p) => `| \`${p.package}\` | \`${p.import}\` | ${escCell(p.purpose ?? '')} |`,
    );
    const pbs = (WORKFLOW_PLAYBOOKS[w.slug] ?? []).map(
      (slug) => `- [\`${slug}\`](/reference/playbooks/${slug}/)`,
    );

    writePage(
      `workflows/${w.slug}.md`,
      {
        title: w.slug,
        description: `${w.summary} (${w.facts.length} facts, ${w.questions.length} questions).`,
        editUrl: `https://git.cafe/dynd/xpo/blob/main/catalog/${w.slug}.yml`,
      },
      `${w.summary}

**Python facts extractor:** \`${w.facts_script ?? 'none'}\`

\`\`\`sh
uvx xpo@latest workflow survey ${w.slug} src/ --format json
uvx xpo@latest workflow start ${w.slug} src/ --format json
\`\`\`

## Automated Python AST checks (${astRows.length})

| Finding kind | Severity | What it catches |
| --- | --- | --- |
${astRows.join('\n')}

## Collected facts (${factRows.length})

| Fact ID | Description | How it is measured |
| --- | --- | --- |
${factRows.join('\n')}

## Checklist questions (${qRows.length})

| Question ID | Question | Why it matters |
| --- | --- | --- |
${qRows.join('\n')}

## Recommended packages (${pkgRows.length})

Survey and start return these as \`packages.installed\` or \`packages.missing\`, read from the nearest \`.venv\` with \`uv pip list\`.

| Package | Import | Purpose |
| --- | --- | --- |
${pkgRows.join('\n')}

${pbs.length ? `## Related playbooks\n\n${pbs.join('\n')}` : ''}
`,
    );
  }
  writeMeta('workflows', 'Workflows', ['index', ...workflows.map((w) => w.slug)]);
}

function generatePlaybooks(catalog, playbookBodies) {
  const playbooks = catalog.playbooks ?? [];
  const rows = playbooks.map(
    (p) => `| [\`${p.slug}\`](/reference/playbooks/${p.slug}/) | ${escCell(p.title)} | \`xpo://playbooks/${p.slug}\` |`,
  );
  writePage(
    'playbooks/index.md',
    {
      title: 'Analysis Playbooks',
      description: `All ${playbooks.length} embedded analysis playbooks shipped inside the xpo binary.`,
      editUrl: 'https://git.cafe/dynd/xpo/blob/main/catalog/playbooks/',
    },
    `Every playbook below is embedded directly inside the \`xpo\` binary and served to coding agents over MCP at \`xpo://playbooks/{slug}\`.

| Slug | Title | MCP resource URI |
| --- | --- | --- |
${rows.join('\n')}
`,
  );

  for (const p of playbooks) {
    const raw = (playbookBodies[p.slug] ?? '').trim();
    // Strip leading H1 title so DocsTitle renders cleanly without duplicate heading
    const body = raw.replace(/^#\s+[^\n]+\n+/, '');
    writePage(
      `playbooks/${p.slug}.md`,
      {
        title: p.title,
        description: p.summary,
        editUrl: `https://git.cafe/dynd/xpo/blob/main/catalog/playbooks/${p.slug}.md`,
      },
      `Read live via MCP resource \`xpo://playbooks/${p.slug}\` or \`workflow_catalog(playbook="${p.slug}")\`.

${body}
`,
    );
  }
  writeMeta('playbooks', 'Playbooks', ['index', ...playbooks.map((p) => p.slug)]);
}

function generateCommands(bin) {
  const manifest = JSON.parse(runXpo(bin, ['commands', '--format', 'json']));
  assert.equal(manifest.version, version, 'commands version');
  const commands = manifest.commands ?? [];
  const rows = commands.map(
    (c) => `| [\`xpo ${c.name}\`](/reference/commands/${c.name}/) | ${escCell(c.summary)} | \`${escCell(c.example)}\` |`,
  );
  writePage(
    'commands/index.md',
    {
      title: 'CLI Reference',
      description: `All ${commands.length} top-level CLI commands (12 leaf commands) in xpo v${manifest.version}.`,
      editUrl: 'https://git.cafe/dynd/xpo/blob/main/src/cli.rs',
    },
    `\`xpo\` v${manifest.version} exposes ${commands.length} top-level commands (including 5 \`workflow\` subcommands and \`provider check\`).

| Command | Summary | Example |
| --- | --- | --- |
${rows.join('\n')}

## Environment variables

| Variable | Purpose |
| --- | --- |
| \`XPD_BIN\` | Absolute path to a checkout build for testing. By default, audits run \`uvx xpd@latest check\`. |
| \`XPO_MCP_ROOT\` | Default sandbox root for \`xpo mcp\` when \`--root\` is omitted |
| \`XPO_MCP_USE_CLIENT_ROOTS\` | Set to \`1\` on stdio MCP to query client roots via MRTR or \`roots/list\` |
| \`XPO_MCP_AUTH_TOKEN\` | Required Bearer token for \`uvx xpo@latest mcp --transport http\` on non-loopback hosts |
`,
  );

  const subcommandMap = {
    workflow: ['survey', 'start', 'status', 'answer', 'finish'],
    provider: ['check'],
  };

  for (const c of commands) {
    const help = runXpo(bin, [c.name, '--help']).trimEnd();
    const subs = subcommandMap[c.name] ?? [];
    const subBlocks = subs.map((sub) => {
      const subHelp = runXpo(bin, [c.name, sub, '--help']).trimEnd();
      return `## xpo ${c.name} ${sub}\n\n\`\`\`text\n${subHelp}\n\`\`\``;
    });
    writePage(
      `commands/${c.name}.md`,
      {
        title: `xpo ${c.name}`,
        description: c.summary,
        editUrl: 'https://git.cafe/dynd/xpo/blob/main/src/cli.rs',
      },
      `${c.summary}

## Example

\`\`\`sh
${c.example}
\`\`\`

## Help output

\`\`\`text
${help}
\`\`\`

${subBlocks.join('\n\n')}
`,
    );
  }
  writeMeta('commands', 'CLI Commands', ['index', ...commands.map((c) => c.name)]);
}

function schemaRows(schema) {
  const props = schema?.properties ?? {};
  const required = new Set(schema?.required ?? []);
  const entries = Object.entries(props);
  if (!entries.length) return 'No parameters.';
  const rows = entries.map(([name, def]) => {
    const type = Array.isArray(def.type) ? def.type.join(' | ') : (def.type ?? 'any');
    const req = required.has(name) ? 'Yes' : 'No';
    return `| \`${name}\` | \`${escCell(type)}\` | ${req} | ${escCell(def.description ?? '')} |`;
  });
  return `| Field | Type | Required | Description |\n| --- | --- | --- | --- |\n${rows.join('\n')}`;
}

function generateMcp(mcp) {
  const toolRows = mcp.tools.map(
    (t) => `| [\`${t.name}\`](/reference/mcp/tools/#${t.name}) | ${escCell(t.description ?? '')} |`,
  );
  writePage(
    'mcp/index.md',
    {
      title: 'MCP Server Reference',
      description: `Live MCP 2026-07-28 inventory for xpo mcp: ${mcp.tools.length} tools, ${mcp.resources.length} resources, ${mcp.templates.length} templates, and ${mcp.prompts.length} prompts.`,
      editUrl: 'https://git.cafe/dynd/xpo/blob/main/src/mcp/mod.rs',
    },
    `\`xpo mcp\` implements MCP \`2026-07-28\` (\`server/discover\`, self-contained instructions, SEP-2663 async background tasks on \`audit_project\` and \`workflow_start\`, SEP-2322 MRTR elicitation on \`workflow_answer\`, structured \`outputSchema\`) plus legacy \`2025-11-25\` compatibility.

## Supported versions

${(mcp.discover?.supportedVersions ?? []).map((v) => `- \`${v}\``).join('\n')}

## Server instructions

\`\`\`text
${(mcp.discover?.instructions ?? '').trim()}
\`\`\`

## Registered tools (${mcp.tools.length})

| Tool | Description |
| --- | --- |
${toolRows.join('\n')}
`,
  );

  const toolSections = mcp.tools.map(
    (t) =>
      `## ${t.name}\n\n${t.description ?? ''}\n\n### Input schema\n\n${schemaRows(t.inputSchema)}\n\n### Output schema\n\n${schemaRows(t.outputSchema)}`,
  );
  writePage(
    'mcp/tools.md',
    {
      title: 'MCP Tools',
      description: `Input and output schemas for all ${mcp.tools.length} xpo MCP tools.`,
      editUrl: 'https://git.cafe/dynd/xpo/blob/main/src/mcp/tools.rs',
    },
    toolSections.join('\n\n'),
  );

  const resRows = mcp.resources.map(
    (r) => `| \`${r.uri}\` | \`${escCell(r.mimeType ?? '')}\` | ${escCell(r.description ?? r.name ?? '')} |`,
  );
  const tplRows = mcp.templates.map(
    (r) => `| \`${r.uriTemplate}\` | \`${escCell(r.mimeType ?? '')}\` | ${escCell(r.description ?? r.name ?? '')} |`,
  );
  writePage(
    'mcp/resources.md',
    {
      title: 'MCP Resources',
      description: `${mcp.resources.length} static resources and ${mcp.templates.length} URI templates.`,
      editUrl: 'https://git.cafe/dynd/xpo/blob/main/src/mcp/surfaces.rs',
    },
    `## Static resources

| URI | MIME type | Description |
| --- | --- | --- |
${resRows.join('\n')}

## URI templates

| Template | MIME type | Description |
| --- | --- | --- |
${tplRows.join('\n')}
`,
  );

  const promptSections = mcp.prompts.map((p) => {
    const args = (p.arguments ?? [])
      .map((a) => `| \`${a.name}\` | ${a.required ? 'Yes' : 'No'} | ${escCell(a.description ?? '')} |`)
      .join('\n');
    return `## ${p.name}\n\n${p.description ?? ''}\n\n| Argument | Required | Description |\n| --- | --- | --- |\n${args}`;
  });
  writePage(
    'mcp/prompts.md',
    {
      title: 'MCP Prompts',
      description: `All ${mcp.prompts.length} guided prompts exposed by xpo mcp.`,
      editUrl: 'https://git.cafe/dynd/xpo/blob/main/src/mcp/surfaces.rs',
    },
    promptSections.join('\n\n'),
  );

  writeMeta('mcp', 'MCP Server', ['index', 'tools', 'resources', 'prompts']);
}

const bin = resolveBinary();
const version = packageVersion();
const cli = runXpo(bin, ['--version']).trim();
console.log(bin, cli, execFileSync('git', ['rev-parse', 'HEAD'], { cwd: repoDir, encoding: 'utf8' }).trim());
assert.equal(cli.split(/\s+/)[1], version, 'CLI version');
rmSync(refDir, { recursive: true, force: true });
mkdirSync(refDir, { recursive: true });

const catalog = JSON.parse(runXpo(bin, ['catalog', '--format', 'json']));
const mcp = introspectMcp(bin, (catalog.playbooks ?? []).map((p) => p.slug));
generateWorkflows(catalog);
generatePlaybooks(catalog, mcp.playbookBodies);
generateCommands(bin);
generateMcp(mcp);
writeMeta('.', 'Reference', ['workflows', 'playbooks', 'commands', 'mcp']);

console.log(
  `xpo generate.mjs: ${catalog.workflows.length} workflows, ${catalog.playbooks.length} playbooks, ${mcp.tools.length} MCP tools`,
);
