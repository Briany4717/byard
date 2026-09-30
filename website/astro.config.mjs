// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import { readFileSync } from 'node:fs';
import { brand } from './brand/brand.mjs';

// byld has no grammar in the highlighter's catalogue; this one is ours.
const byld = JSON.parse(readFileSync(new URL('./src/byld.tmLanguage.json', import.meta.url), 'utf8'));

// https://astro.build/config
export default defineConfig({
	integrations: [
		starlight({
			title: brand.name,
			description: brand.description,
			logo: brand.logo,
			favicon: '/favicon.svg',
			customCss: ['./brand/brand.css'],
			social: [{ icon: 'github', label: 'Source', href: brand.repository }],
			editLink: { baseUrl: `${brand.repository}/edit/main/website/` },
			lastUpdated: true,
			expressiveCode: {
				shiki: { langs: [byld] },
				// Both schemes follow the site's own light and dark.
				themes: ['github-dark-default', 'github-light-default'],
			},
			sidebar: [
				{
					label: 'Start here',
					items: [
						{ label: 'Introduction', slug: 'start/introduction' },
						{ label: 'Install', slug: 'start/install' },
						{ label: 'Quick start', slug: 'start/quick-start' },
						{ label: 'Your first app', slug: 'start/first-app' },
						{ label: 'A project, file by file', slug: 'start/project' },
					],
				},
				{
					label: 'Guides',
					items: [
						{ label: 'Layout', slug: 'guides/layout' },
						{ label: 'State and data', slug: 'guides/state' },
						{ label: 'Styling and states', slug: 'guides/styling' },
						{ label: 'Themes and dark mode', slug: 'guides/themes' },
						{ label: 'Text and fonts', slug: 'guides/text' },
						{ label: 'Animation', slug: 'guides/animation' },
						{ label: 'Drawing with Canvas', slug: 'guides/canvas' },
						{ label: 'Navigation', slug: 'guides/navigation' },
						{ label: 'Overlays', slug: 'guides/overlays' },
						{ label: 'Scrolling', slug: 'guides/scrolling' },
						{ label: 'Forms and text input', slug: 'guides/forms' },
						{ label: 'Networking and storage', slug: 'guides/networking' },
						{ label: 'Rust controllers', slug: 'guides/controllers' },
						{ label: 'Native widgets', slug: 'guides/native-widgets' },
						{ label: 'Packages', slug: 'guides/packages' },
						{ label: 'Testing your app', slug: 'guides/testing' },
						{ label: 'Performance and the dev loop', slug: 'guides/performance' },
						{ label: 'Shipping your app', slug: 'guides/shipping' },
					],
				},
				{
					label: 'Reference',
					items: [
						{ label: 'The byld language', slug: 'reference/language' },
						{ label: 'Elements', slug: 'reference/elements' },
						{ label: 'byard.toml', slug: 'reference/manifest' },
						{ label: 'Theme tokens', slug: 'reference/theme-tokens' },
						{ label: 'Command line', slug: 'reference/cli' },
					],
				},
				{
					label: 'Concepts',
					items: [
						{ label: 'How Byard works', slug: 'concepts/architecture' },
						{ label: 'Reactivity', slug: 'concepts/reactivity' },
						{ label: 'Byard compared', slug: 'concepts/comparison' },
					],
				},
			],
		}),
	],
});
