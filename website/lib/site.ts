export const site = {
  id: 'xpo' as const,
  name: 'xpo',
  version: process.env.NEXT_PUBLIC_DOCS_VERSION,
  domain: 'xpo.dynd.ai',
  origin: (process.env.XPO_DOCS_URL ?? 'https://xpo.dynd.ai').replace(/\/$/, ''),
  tagline: 'Durable Duroxide analysis workflows, cross-tool audits, and quests for Python data science.',
  repoUrl: 'https://github.com/bjoernaagaard/xpo',
  branch: 'main',
  accentLight: '#b45309',
  accentDark: '#f59e0b',
};

export function pageMarkdownUrl(slugs: string[]): string {
  return slugs.length === 0
    ? '/llms.mdx/index/content.md'
    : `/llms.mdx/${slugs.join('/')}/content.md`;
}

export function pageSourceUrl(filePath: string, customEditUrl?: string): string {
  if (customEditUrl) return customEditUrl;
  return `${site.repoUrl}/blob/${site.branch}/website/content/docs/${filePath}`;
}
