export interface DocNavItem {
	readonly title: string;
	readonly to: string;
	readonly exact?: boolean;
}

export interface DocNavSubGroup {
	readonly label: string;
	readonly items: readonly DocNavItem[];
}

export interface DocNavGroup {
	readonly label: string;
	readonly items: readonly DocNavItem[];
	readonly groups: readonly DocNavSubGroup[];
}

export interface DocPagerEntry {
	readonly to: string;
	readonly prevTo: string;
	readonly prevTitle: string;
	readonly nextTo: string;
	readonly nextTitle: string;
}

export const DOCS_NAV: readonly DocNavGroup[] = [
	{
		label: 'Start',
		items: [
			{ title: 'Overview', to: '/docs', exact: true },
			{ title: 'Getting started', to: '/docs/getting-started' },
			{ title: 'Choosing a layer', to: '/docs/layers' },
		],
		groups: [],
	},
	{
		label: 'Core concepts',
		items: [
			{ title: 'Architecture', to: '/docs/architecture' },
			{ title: 'Reactivity and components', to: '/docs/reactivity' },
			{ title: 'Routing and layouts', to: '/docs/routing' },
			{ title: 'MDX content', to: '/docs/mdx' },
			{ title: 'Compiler rules and diagnostics', to: '/docs/compiler' },
		],
		groups: [],
	},
	{
		label: 'Full-stack concepts',
		items: [
			{ title: 'Data loading and responses', to: '/docs/data-loading' },
			{ title: 'Server actions and RPC', to: '/docs/actions' },
			{ title: 'Sealed handles and Vault', to: '/docs/server-handles' },
			{ title: 'Streaming and prefetch', to: '/docs/streaming' },
			{ title: 'Assets, styling, and security', to: '/docs/assets-security' },
		],
		groups: [],
	},
	{
		label: 'Backends',
		items: [],
		groups: [
			{
				label: 'Rust',
				items: [
					{ title: 'Overview and routing', to: '/docs/backends/rust', exact: true },
					{ title: 'Actions, handles, and Vault', to: '/docs/backends/rust/actions-handles' },
					{ title: 'kelva-hyper server', to: '/docs/backends/rust/server' },
					{ title: 'Rust API reference', to: '/docs/backends/rust/api' },
				],
			},
		],
	},
	{
		label: 'Guides',
		items: [
			{ title: 'Layer 0 static MPA', to: '/docs/guides/layer-0-mpa' },
			{ title: 'Layer 1 SPA', to: '/docs/guides/layer-1-spa' },
			{ title: 'Layer 2 full-stack SSR', to: '/docs/guides/layer-2-ssr' },
			{ title: 'Writing compiler plugins', to: '/docs/guides/plugins' },
		],
		groups: [],
	},
	{
		label: 'Operations',
		items: [
			{ title: 'Performance inspection', to: '/docs/inspect' },
			{ title: 'Production and deployment', to: '/docs/deployment' },
		],
		groups: [],
	},
	{
		label: 'Reference',
		items: [
			{ title: 'kelvac CLI', to: '/docs/reference/cli' },
			{ title: 'kelva.toml', to: '/docs/reference/config' },
			{ title: '@kelva/core', to: '/docs/reference/core' },
			{ title: '@kelva/router', to: '/docs/reference/router' },
			{ title: '@kelva/vite', to: '/docs/reference/vite' },
			{ title: 'Wire protocols', to: '/docs/reference/protocols' },
		],
		groups: [],
	},
];

export const DOCS_FLAT: readonly DocNavItem[] = DOCS_NAV.flatMap((group) => [...group.items, ...group.groups.flatMap((sub) => sub.items)]);
