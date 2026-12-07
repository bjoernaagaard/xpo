import { satteri } from '@astrojs/markdown-satteri';
import starlight from '@astrojs/starlight';
import { defineConfig } from 'astro/config';

const REPO_URL = 'https://git.cafe/dynd/xpo';
const siteUrl = new URL(process.env.XPO_DOCS_URL ?? 'https://xpo-docs.aagaardbs.workers.dev/');

export default defineConfig({
  site: siteUrl.origin,
  base: siteUrl.pathname,
  output: 'static',
  outDir: '../site',
  markdown: {
    processor: satteri({
      features: { smartPunctuation: false },
    }),
  },
  integrations: [
    starlight({
      title: 'xpo',
      description: 'Durable Duroxide analysis and workflow orchestrator for Python data science, forecasting, modeling, optimization, and DSPy.',
      social: [{ icon: 'external', label: 'GitCafe', href: REPO_URL }],
      editLink: { baseUrl: `${REPO_URL}/blob/main/website/` },
      sidebar: [
        { label: 'Get started', link: '/' },
        { label: 'Commands', slug: 'commands' },
        { label: 'Workflows', slug: 'workflows' },
        { label: 'MCP Server', slug: 'mcp' },
      ],
      pagefind: true,
    }),
  ],
});
