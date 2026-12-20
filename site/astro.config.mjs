// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import { unified } from '@astrojs/markdown-remark';
import starlightLinksValidator from 'starlight-links-validator';
import { remarkDefinitionList, defListHastHandlers } from 'remark-definition-list';
import remarkMdLinks from './src/plugins/remark-md-links.mjs';

const base = '/';
const repo = 'https://github.com/ZamboniL/approbo';
const site = 'https://approbo.app';
// The link preview image (docs/social-preview.png), the same one the landing page uses.
// Starlight already writes the docs' other og: and twitter: tags.
const ogImage = `${site}${base}og.png`;
const ogImageAlt = 'The Approbo wordmark and tagline next to the review window, with a rejected hunk';
const meta = (attr, key, content) => ({ tag: 'meta', attrs: { [attr]: key, content } });

export default defineConfig({
	site,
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
			head: [
				meta('property', 'og:image', ogImage),
				meta('property', 'og:image:type', 'image/png'),
				meta('property', 'og:image:width', '1280'),
				meta('property', 'og:image:height', '640'),
				meta('property', 'og:image:alt', ogImageAlt),
				meta('name', 'twitter:image', ogImage),
				meta('name', 'twitter:image:alt', ogImageAlt),
			],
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
