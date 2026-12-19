use crate::scaffold::types::{
    BackendId, GeneratedFile, ScaffoldLayer, StylingChoice, TemplateContext,
};

struct UiClasses {
    topbar: &'static str,
    brand: &'static str,
    nav_links: &'static str,
    nav_link: &'static str,
    nav_link_active_mpa: &'static str,
    nav_link_active_router: &'static str,
    card: &'static str,
    badge: &'static str,
    heading: &'static str,
    muted: &'static str,
    count_row: &'static str,
    actions_row: &'static str,
    btn_primary: &'static str,
}

const CSS_CLASSES: UiClasses = UiClasses {
    topbar: "topbar",
    brand: "brand",
    nav_links: "nav-links",
    nav_link: "nav-link",
    nav_link_active_mpa: "nav-link nav-link--active",
    nav_link_active_router: "nav-link--active",
    card: "card",
    badge: "badge",
    heading: "",
    muted: "muted",
    count_row: "",
    actions_row: "actions-row",
    btn_primary: "btn btn--primary",
};

const TAILWIND_CLASSES: UiClasses = UiClasses {
    topbar: "mb-6 flex items-center justify-between gap-4 border-b border-zinc-800 pb-4",
    brand: "font-bold text-white transition hover:text-sky-300",
    nav_links: "flex items-center gap-3",
    nav_link: "rounded-md px-2.5 py-1.5 text-sm text-zinc-300 transition hover:bg-zinc-800 hover:text-white",
    nav_link_active_mpa: "rounded-md bg-sky-500/15 px-2.5 py-1.5 text-sm font-medium text-sky-300",
    nav_link_active_router: "bg-sky-500/15! font-medium text-sky-300!",
    card: "rounded-xl border border-zinc-800 bg-zinc-900 p-6",
    badge: "inline-block rounded-full bg-sky-500/15 px-2.5 py-0.5 text-xs font-semibold text-sky-300",
    heading: "mt-3 mb-2 text-2xl font-bold tracking-tight text-white",
    muted: "text-sm text-zinc-400",
    count_row: "mt-4 text-sm text-zinc-200",
    actions_row: "mt-5 flex flex-wrap gap-3",
    btn_primary: "inline-flex cursor-pointer items-center justify-center rounded-lg bg-sky-600 px-4 py-2 text-sm font-medium text-white transition hover:bg-sky-500",
};

const fn ui_classes(styling: StylingChoice) -> &'static UiClasses {
    match styling {
        StylingChoice::Css => &CSS_CLASSES,
        StylingChoice::Tailwind => &TAILWIND_CLASSES,
    }
}

fn class_attr(class: &str) -> String {
    if class.is_empty() {
        String::new()
    } else {
        format!(" class=\"{class}\"")
    }
}

fn escape_js_single_quoted(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\'', "\\'")
}

fn escape_js_template_literal(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('`', "\\`")
        .replace("${", "\\${")
}

fn escape_html_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_jsx_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '{' => out.push_str("&#123;"),
            '}' => out.push_str("&#125;"),
            _ => out.push(ch),
        }
    }
    out
}

fn indent_block(content: &str, tabs: usize) -> String {
    let prefix = "\t".repeat(tabs);
    content
        .lines()
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                format!("{prefix}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn wrap_shell(styling: StylingChoice, inner: &str) -> String {
    match styling {
        StylingChoice::Css => {
            let body = indent_block(inner, 2);
            format!("\t<div class=\"app-shell\">\n{body}\n\t</div>")
        }
        StylingChoice::Tailwind => {
            let body = indent_block(inner, 3);
            format!(
                "\t<div class=\"min-h-screen bg-zinc-950 text-zinc-100 antialiased\">\n\t\t<div class=\"mx-auto max-w-3xl px-5 py-8\">\n{body}\n\t\t</div>\n\t</div>"
            )
        }
    }
}

fn render_vite_config(styling: StylingChoice, mode: &str, static_port: Option<u16>) -> String {
    let is_tailwind = styling == StylingChoice::Tailwind;
    let tailwind_import = if is_tailwind {
        "import tailwindcss from '@tailwindcss/vite';\n"
    } else {
        ""
    };
    let kelva_plugin = if static_port.is_none() {
        format!("kelva({{ mode: '{mode}', config: '../kelva.toml' }})")
    } else {
        format!("kelva({{ mode: '{mode}' }})")
    };
    let plugins = if is_tailwind {
        format!("[tailwindcss(), {kelva_plugin}]")
    } else {
        format!("[{kelva_plugin}]")
    };

    if let Some(port) = static_port {
        format!(
            r"import {{ kelva }} from '@kelva/vite';
{tailwind_import}import {{ defineConfig }} from 'vite';

export default defineConfig({{
	root: 'src',
	plugins: {plugins},
	resolve: {{ tsconfigPaths: true }},
	server: {{ host: '127.0.0.1', port: {port} }},
	preview: {{ host: '127.0.0.1', port: {port} }},
	build: {{ outDir: '../dist', emptyOutDir: true }},
}});
"
        )
    } else {
        format!(
            r"import {{ kelva }} from '@kelva/vite';
{tailwind_import}import {{ defineConfig }} from 'vite';

export default defineConfig({{ plugins: {plugins}, resolve: {{ tsconfigPaths: true }} }});
"
        )
    }
}

fn render_mpa_html_shell(title: &str) -> String {
    let title = escape_html_text(title);
    format!(
        r#"<!doctype html>
<html lang="en">
	<head>
		<meta charset="utf-8" />
		<meta name="viewport" content="width=device-width, initial-scale=1" />
		<title>{title}</title>
		<link rel="stylesheet" href="/style.css" />
	</head>
	<body>
		<div id="app"></div>
	</body>
</html>
"#
    )
}

fn render_spa_html_shell(title: &str) -> String {
    let title = escape_html_text(title);
    format!(
        r#"<!doctype html>
<html lang="en">
	<head>
		<meta charset="utf-8" />
		<meta name="viewport" content="width=device-width, initial-scale=1" />
		<title>{title}</title>
	</head>
	<body>
		<div id="app"></div>
		<script type="module" src="/main.tsx"></script>
	</body>
</html>
"#
    )
}

fn render_mpa_navbar(title: &str, styling: StylingChoice) -> String {
    let title = escape_jsx_text(title);
    let ui = ui_classes(styling);
    let nav_items = match styling {
        StylingChoice::Css => format!(
            r#"			<a href="/" class={{props.active === 'home' ? '{nav_active}' : '{nav_link}'}}>
				Home
			</a>
			<a href="/about/" class={{props.active === 'about' ? '{nav_active}' : '{nav_link}'}}>
				About
			</a>"#,
            nav_active = ui.nav_link_active_mpa,
            nav_link = ui.nav_link,
        ),
        StylingChoice::Tailwind => format!(
            r#"			<a
				href="/"
				class={{
					props.active === 'home'
						? '{nav_active}'
						: '{nav_link}'
				}}>
				Home
			</a>
			<a
				href="/about/"
				class={{
					props.active === 'about'
						? '{nav_active}'
						: '{nav_link}'
				}}>
				About
			</a>"#,
            nav_active = ui.nav_link_active_mpa,
            nav_link = ui.nav_link,
        ),
    };
    format!(
        r#"import type {{ Component }} from '@kelva/core';

export interface NavbarProps {{
	active: 'home' | 'about';
}}

export const Navbar: Component<NavbarProps> = (props) => (
	<header class="{topbar}">
		<a href="/" class="{brand}">
			{title}
		</a>
		<nav aria-label="Primary" class="{nav_links}">
{nav_items}
		</nav>
	</header>
);

export default Navbar;
"#,
        topbar = ui.topbar,
        brand = ui.brand,
        nav_links = ui.nav_links,
    )
}

fn render_router_navbar(title: &str, styling: StylingChoice) -> String {
    let title = escape_jsx_text(title);
    let ui = ui_classes(styling);
    let nav_items = match styling {
        StylingChoice::Css => format!(
            r#"			<Link to="/" exact class="{nav_link}" activeClass="{nav_active}" prefetch="hover">
				Home
			</Link>
			<Link to="/about" class="{nav_link}" activeClass="{nav_active}" prefetch="hover">
				About
			</Link>"#,
            nav_link = ui.nav_link,
            nav_active = ui.nav_link_active_router,
        ),
        StylingChoice::Tailwind => format!(
            r#"			<Link
				to="/"
				exact
				class="{nav_link}"
				activeClass="{nav_active}"
				prefetch="hover">
				Home
			</Link>
			<Link
				to="/about"
				class="{nav_link}"
				activeClass="{nav_active}"
				prefetch="hover">
				About
			</Link>"#,
            nav_link = ui.nav_link,
            nav_active = ui.nav_link_active_router,
        ),
    };
    format!(
        r#"import type {{ Component }} from '@kelva/core';

import {{ Link }} from '@kelva/router';

export const Navbar: Component = () => (
	<header class="{topbar}">
		<Link to="/" exact class="{brand}" prefetch="hover">
			{title}
		</Link>
		<nav aria-label="Primary" class="{nav_links}">
{nav_items}
		</nav>
	</header>
);

export default Navbar;
"#,
        topbar = ui.topbar,
        brand = ui.brand,
        nav_links = ui.nav_links,
    )
}

fn render_increment_button(styling: StylingChoice) -> String {
    let btn_primary = ui_classes(styling).btn_primary;
    match styling {
        StylingChoice::Css => format!(
            r#"				<button type="button" class="{btn_primary}" onClick$={{handleIncrement}}>
					Increment
				</button>"#
        ),
        StylingChoice::Tailwind => format!(
            r#"				<button
					type="button"
					class="{btn_primary}"
					onClick$={{handleIncrement}}>
					Increment
				</button>"#
        ),
    }
}

fn render_back_home_link(styling: StylingChoice, tabs: usize) -> String {
    let btn_primary = ui_classes(styling).btn_primary;
    let indent = "\t".repeat(tabs);
    let inner_indent = "\t".repeat(tabs + 1);
    match styling {
        StylingChoice::Css => format!(
            "{indent}<Link to=\"/\" class=\"{btn_primary}\" prefetch=\"hover\">\n{inner_indent}Back to Home\n{indent}</Link>"
        ),
        StylingChoice::Tailwind => format!(
            "{indent}<Link\n{inner_indent}to=\"/\"\n{inner_indent}class=\"{btn_primary}\"\n{inner_indent}prefetch=\"hover\">\n{inner_indent}Back to Home\n{indent}</Link>"
        ),
    }
}

fn render_client_counter_card(
    title: &str,
    badge: &str,
    description: &str,
    styling: StylingChoice,
) -> String {
    let title = escape_jsx_text(title);
    let ui = ui_classes(styling);
    let heading_class = class_attr(ui.heading);
    let count_class = class_attr(ui.count_row);
    let button = render_increment_button(styling);
    format!(
        r#"import type {{ Component }} from '@kelva/core';

import {{ lazy$, signal }} from '@kelva/core';

export const CounterCard: Component = () => {{
	const count = signal(0);

	const handleIncrement = lazy$(() => {{
		count.value += 1;
	}});

	return (
		<section class="{card}">
			<span class="{badge_class}">{badge}</span>
			<h1{heading_class}>{title}</h1>
			<p class="{muted}">{description}</p>
			<p{count_class}>
				Count: <strong>{{count}}</strong>
			</p>
			<div class="{actions_row}">
{button}
			</div>
		</section>
	);
}};

export default CounterCard;
"#,
        card = ui.card,
        badge_class = ui.badge,
        muted = ui.muted,
        actions_row = ui.actions_row,
    )
}

fn render_ssr_counter_card(title: &str, use_rust_rpc: bool, styling: StylingChoice) -> String {
    let title = escape_jsx_text(title);
    let ui = ui_classes(styling);
    let heading_class = class_attr(ui.heading);
    let count_class = class_attr(ui.count_row);
    let button = render_increment_button(styling);

    let (rpc_import, increment_handler) = if use_rust_rpc {
        (
            "\nimport { incrementCounter } from '~/rpc.gen';\n\n",
            "lazy$(async () => {\n\t\tconst nextCount = await incrementCounter(count.value, i32(1));\n\t\tcount.value = nextCount;\n\t});",
        )
    } else {
        (
            "\n",
            "lazy$(() => {\n\t\tcount.value = i32(count.value + 1);\n\t});",
        )
    };

    format!(
        r#"import type {{ Component }} from '@kelva/core';

import {{ i32, lazy$, signal }} from '@kelva/core';
{rpc_import}export interface CounterCardProps {{
	initialCount: i32;
	greeting: string;
}}

export const CounterCard: Component<CounterCardProps> = (props) => {{
	const count = signal<i32>(props.initialCount);

	const handleIncrement = {increment_handler}

	return (
		<section class="{card}">
			<span class="{badge_class}">Layer 2 · SSR</span>
			<h1{heading_class}>{title}</h1>
			<p class="{muted}">{{props.greeting}}</p>
			<p{count_class}>
				Count: <strong>{{count}}</strong>
			</p>
			<div class="{actions_row}">
{button}
			</div>
		</section>
	);
}};

export default CounterCard;
"#,
        card = ui.card,
        badge_class = ui.badge,
        muted = ui.muted,
        actions_row = ui.actions_row,
    )
}

fn generate_layer0_files(ctx: &TemplateContext<'_>) -> Vec<GeneratedFile> {
    let title = &ctx.options.title;
    let jsx_title = escape_jsx_text(title);
    let js_title = escape_js_single_quoted(title);
    let styling = ctx.options.styling;
    let ui = ui_classes(styling);
    let heading_class = class_attr(ui.heading);

    let home_shell = wrap_shell(
        styling,
        "<Navbar active=\"home\" />\n<main>\n\t<CounterCard />\n</main>",
    );
    let about_inner = format!(
        r#"<Navbar active="about" />
<main>
	<section class="{card}">
		<span class="{badge}">Layer 0 · MPA</span>
		<h1{heading_class}>About {jsx_title}</h1>
		<p class="{muted}">Each page under src/pages/ builds into its own standalone HTML entry point.</p>
		<div class="{actions_row}">
			<a href="/" class="{btn_primary}">
				Back to Home
			</a>
		</div>
	</section>
</main>"#,
        card = ui.card,
        badge = ui.badge,
        muted = ui.muted,
        actions_row = ui.actions_row,
        btn_primary = ui.btn_primary,
    );
    let about_shell = wrap_shell(styling, &about_inner);

    vec![
        GeneratedFile {
            path: "vite.config.ts".to_owned(),
            content: render_vite_config(styling, "mpa", Some(4170)),
        },
        GeneratedFile {
            path: "src/index.html".to_owned(),
            content: render_mpa_html_shell(title),
        },
        GeneratedFile {
            path: "src/components/Navbar/index.tsx".to_owned(),
            content: render_mpa_navbar(title, styling),
        },
        GeneratedFile {
            path: "src/components/CounterCard/index.tsx".to_owned(),
            content: render_client_counter_card(
                title,
                "Layer 0 · MPA",
                "File-based multi-page app built with @kelva/core and @kelva/vite.",
                styling,
            ),
        },
        GeneratedFile {
            path: "src/pages/index.tsx".to_owned(),
            content: format!(
                r"import type {{ Component }} from '@kelva/core';

import {{ CounterCard }} from '~/components/CounterCard';
import {{ Navbar }} from '~/components/Navbar';

export const head = {{ title: '{js_title}' }};

export const HomePage: Component = () => (
{home_shell}
);

export default HomePage;
"
            ),
        },
        GeneratedFile {
            path: "src/pages/about/index.tsx".to_owned(),
            content: format!(
                r"import type {{ Component }} from '@kelva/core';

import {{ Navbar }} from '~/components/Navbar';

export const head = {{ title: 'About - {js_title}' }};

export const AboutPage: Component = () => (
{about_shell}
);

export default AboutPage;
"
            ),
        },
    ]
}

fn generate_layer1_files(ctx: &TemplateContext<'_>) -> Vec<GeneratedFile> {
    let title = &ctx.options.title;
    let jsx_title = escape_jsx_text(title);
    let js_title = escape_js_single_quoted(title);
    let js_tpl_title = escape_js_template_literal(title);
    let styling = ctx.options.styling;
    let ui = ui_classes(styling);
    let heading_class = class_attr(ui.heading);
    let layout_shell = wrap_shell(styling, "<Navbar />\n<main>\n\t<Slot />\n</main>");
    let about_back_link = render_back_home_link(styling, 3);
    let not_found_back_link = render_back_home_link(styling, 4);

    vec![
        GeneratedFile {
            path: "vite.config.ts".to_owned(),
            content: render_vite_config(styling, "spa", Some(4171)),
        },
        GeneratedFile {
            path: "src/index.html".to_owned(),
            content: render_spa_html_shell(title),
        },
        GeneratedFile {
            path: "src/main.tsx".to_owned(),
            content: r"import { routes } from 'virtual:kelva/routes';
import { mount } from '@kelva/core';
import { Router } from '@kelva/router';

import './style.css';

mount(() => <Router routes={routes} />, '#app');
"
            .to_owned(),
        },
        GeneratedFile {
            path: "src/components/Navbar/index.tsx".to_owned(),
            content: render_router_navbar(title, styling),
        },
        GeneratedFile {
            path: "src/components/CounterCard/index.tsx".to_owned(),
            content: render_client_counter_card(
                title,
                "Layer 1 · SPA",
                "Client-side directory routing powered by @kelva/router and @kelva/vite.",
                styling,
            ),
        },
        GeneratedFile {
            path: "src/routes/layout.tsx".to_owned(),
            content: format!(
                r"import type {{ Component }} from '@kelva/core';
import type {{ DocumentHead }} from '@kelva/router';

import {{ Slot }} from '@kelva/router';

import {{ Navbar }} from '~/components/Navbar';

export const RootLayout: Component = () => (
{layout_shell}
);

export const head: DocumentHead = ({{ head }}) => ({{ title: head.title ? `${{head.title}} - {js_tpl_title}` : '{js_title}' }});

export default RootLayout;
"
            ),
        },
        GeneratedFile {
            path: "src/routes/index.tsx".to_owned(),
            content: r"import type { Component } from '@kelva/core';
import type { DocumentHead } from '@kelva/router';

import { CounterCard } from '~/components/CounterCard';

export const HomePage: Component = () => <CounterCard />;

export const head: DocumentHead = { title: 'Home' };

export default HomePage;
"
            .to_owned(),
        },
        GeneratedFile {
            path: "src/routes/about/index.tsx".to_owned(),
            content: format!(
                r#"import type {{ Component }} from '@kelva/core';
import type {{ DocumentHead }} from '@kelva/router';

import {{ Link }} from '@kelva/router';

export const AboutPage: Component = () => (
	<section class="{card}">
		<span class="{badge}">Layer 1 · SPA</span>
		<h1{heading_class}>About {jsx_title}</h1>
		<p class="{muted}">Routes under src/routes/ are discovered automatically by @kelva/vite.</p>
		<div class="{actions_row}">
{about_back_link}
		</div>
	</section>
);

export const head: DocumentHead = {{ title: 'About' }};

export default AboutPage;
"#,
                card = ui.card,
                badge = ui.badge,
                muted = ui.muted,
                actions_row = ui.actions_row,
            ),
        },
        GeneratedFile {
            path: "src/routes/404.tsx".to_owned(),
            content: format!(
                r#"import type {{ Component }} from '@kelva/core';
import type {{ DocumentHead }} from '@kelva/router';

import {{ Link, useLocation }} from '@kelva/router';

export const NotFoundPage: Component = () => {{
	const location = useLocation();

	return (
		<section class="{card}">
			<span class="{badge}">404</span>
			<h1{heading_class}>Page Not Found</h1>
			<p class="{muted}">
				No route matches <code>{{() => location.value.pathname}}</code>.
			</p>
			<div class="{actions_row}">
{not_found_back_link}
			</div>
		</section>
	);
}};

export const head: DocumentHead = {{ title: 'Not Found' }};

export default NotFoundPage;
"#,
                card = ui.card,
                badge = ui.badge,
                muted = ui.muted,
                actions_row = ui.actions_row,
            ),
        },
    ]
}

fn generate_layer2_files(ctx: &TemplateContext<'_>) -> Vec<GeneratedFile> {
    let title = &ctx.options.title;
    let jsx_title = escape_jsx_text(title);
    let js_title = escape_js_single_quoted(title);
    let styling = ctx.options.styling;
    let use_rust_rpc = ctx.options.backend == Some(BackendId::RustHyper);
    let ui = ui_classes(styling);
    let heading_class = class_attr(ui.heading);
    let layout_shell = wrap_shell(styling, "<Navbar />\n<main>\n\t<Slot />\n</main>");
    let about_back_link = render_back_home_link(styling, 3);
    let not_found_back_link = render_back_home_link(styling, 3);

    vec![
        GeneratedFile {
            path: "web/vite.config.ts".to_owned(),
            content: render_vite_config(styling, "ssr", None),
        },
        GeneratedFile {
            path: "web/src/components/Navbar/index.tsx".to_owned(),
            content: render_router_navbar(title, styling),
        },
        GeneratedFile {
            path: "web/src/components/CounterCard/index.tsx".to_owned(),
            content: render_ssr_counter_card(title, use_rust_rpc, styling),
        },
        GeneratedFile {
            path: "web/src/routes/layout.tsx".to_owned(),
            content: format!(
                r"import type {{ Component }} from '@kelva/core';

import {{ Slot }} from '@kelva/router';

import {{ Navbar }} from '~/components/Navbar';

import '../style.css';

export const RootLayout: Component = () => (
{layout_shell}
);

export default RootLayout;
"
            ),
        },
        GeneratedFile {
            path: "web/src/routes/index.tsx".to_owned(),
            content: format!(
                r"import type {{ Component, i32 }} from '@kelva/core';

import {{ CounterCard }} from '~/components/CounterCard';

export const head = {{ title: '{js_title}', description: 'Full-stack resumable SSR application powered by Kelva.' }};

export interface HomeProps {{
	initialCount: i32;
	greeting: string;
}}

export const HomePage: Component<HomeProps> = (props) => <CounterCard initialCount={{props.initialCount}} greeting={{props.greeting}} />;

export default HomePage;
"
            ),
        },
        GeneratedFile {
            path: "web/src/routes/about/index.tsx".to_owned(),
            content: format!(
                r#"import type {{ Component }} from '@kelva/core';

import {{ Link }} from '@kelva/router';

export const head = {{ title: 'About - {js_title}', description: 'About {js_title}.' }};

export interface AboutProps {{
	summary: string;
}}

export const AboutPage: Component<AboutProps> = (props) => (
	<section class="{card}">
		<span class="{badge}">Layer 2 · SSR</span>
		<h1{heading_class}>About {jsx_title}</h1>
		<p class="{muted}">{{props.summary}}</p>
		<div class="{actions_row}">
{about_back_link}
		</div>
	</section>
);

export default AboutPage;
"#,
                card = ui.card,
                badge = ui.badge,
                muted = ui.muted,
                actions_row = ui.actions_row,
            ),
        },
        GeneratedFile {
            path: "web/src/routes/404.tsx".to_owned(),
            content: format!(
                r#"import type {{ Component }} from '@kelva/core';

import {{ Link }} from '@kelva/router';

export const head = {{ title: 'Not Found - {js_title}', description: 'The requested page could not be found.' }};

export const NotFoundPage: Component = () => (
	<section class="{card}">
		<span class="{badge}">404</span>
		<h1{heading_class}>Page Not Found</h1>
		<p class="{muted}">The page you requested does not exist or has moved.</p>
		<div class="{actions_row}">
{not_found_back_link}
		</div>
	</section>
);

export default NotFoundPage;
"#,
                card = ui.card,
                badge = ui.badge,
                muted = ui.muted,
                actions_row = ui.actions_row,
            ),
        },
    ]
}

pub(crate) fn generate_frontend_files(ctx: &TemplateContext<'_>) -> Vec<GeneratedFile> {
    match ctx.options.layer {
        ScaffoldLayer::Layer0 => generate_layer0_files(ctx),
        ScaffoldLayer::Layer1 => generate_layer1_files(ctx),
        ScaffoldLayer::Layer2 => generate_layer2_files(ctx),
    }
}
