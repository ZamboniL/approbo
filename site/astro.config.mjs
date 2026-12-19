// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import { unified } from '@astrojs/markdown-remark';
import starlightLinksValidator from 'starlight-links-validator';
import { remarkDefinitionList, defListHastHandlers } from 'remark-definition-list';
import remarkMdLinks from './src/plugins/remark-md-links.mjs';

const base = '/';
const repo = 'https://github.com/ZamboniL/approbo';

export default defineConfig({
	site: 'https://approbo.app',
	base,
	trailingSlash: 'always',
	// The setup page used to be about Claude Code only
	redirects: { '/docs/claude-code/': '/docs/agents/' },
	markdown: {
		processor: unified({
			remarkPlugins: [remarkDefinitionList, [remarkMdLinks, { base }]],
			remarkRehype: { handlers: defListHastHandlers },
		}),
	},
	integrations: [
		starlight({
			title: 'Approbo',
			description: 'Hunk-by-hunk review of AI-written code changes, fed back to the agent.',
			favicon: '/favicon.svg',
			social: [{ icon: 'github', label: 'GitHub', href: repo }],
			editLink: { baseUrl: `${repo}/edit/main/site/` },
			lastUpdated: false,
			customCss: [
				'@fontsource-variable/geist',
				'@fontsource-variable/geist-mono',
				'./src/styles/docs.css',
			],
			components: {
				Header: './src/components/DocsHeader.astro',
			},
			expressiveCode: {
				themes: ['github-dark-default', 'github-light-default'],
				styleOverrides: {
					borderRadius: '7px',
					codeFontFamily: "'Geist Mono Variable', ui-monospace, monospace",
					uiFontFamily: "'Geist Variable', system-ui, sans-serif",
				},
			},
			plugins: [starlightLinksValidator({ errorOnLocalLinks: false })],
			sidebar: [
				{ label: 'Introduction', link: '/docs/' },
				{
					label: 'Getting started',
					items: ['docs/install', 'docs/quick-start', 'docs/agents'],
				},
				{
					label: 'How approbo works',
					items: ['docs/how-it-works', 'docs/sessions', 'docs/feedback'],
				},
				{
					label: 'Reviewing',
					items: [
						'docs/reviewing',
						'docs/risk-flags',
						'docs/turn',
						'docs/agent-notes',
						'docs/watch',
					],
				},
				{
					label: 'Diffs from anywhere',
					items: ['docs/sources', 'docs/pull-requests', 'docs/pager', 'docs/jujutsu'],
				},
				{
					label: 'Setting it up',
					items: [
						'docs/configuration',
						'docs/environment',
						'docs/highlighting',
						'docs/language-packs',
						'docs/agent-packs',
						'docs/plugins',
					],
				},
				{
					label: 'Reference',
					items: [
						'docs/cli',
						'docs/keys',
						'docs/notes-format',
						'docs/files',
						'docs/other-tools',
						'docs/limitations',
						'docs/troubleshooting',
					],
				},
			],
		}),
	],
});
