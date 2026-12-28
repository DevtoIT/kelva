use serde_json::{Map, Value, json};

use crate::scaffold::types::{
    BackendId, GeneratedFile, LinterChoice, ScaffoldLayer, StylingChoice, TemplateContext,
    format_json, versions,
};

fn render_gitignore(ctx: &TemplateContext<'_>) -> String {
    let mut lines = vec![
        "node_modules/",
        "dist/",
        ".DS_Store",
        "*.log",
        ".env",
        ".env.*",
        "!.env.example",
    ];
    if ctx.options.layer == ScaffoldLayer::Layer2 {
        lines.extend([
            "gen/",
            "web/dist/",
            "web/node_modules/",
            "web/src/rpc.gen.ts",
        ]);
        if ctx.options.backend == Some(BackendId::RustHyper) {
            lines.push("server/target/");
        }
    }
    format!("{}\n", lines.join("\n"))
}

fn render_tsconfig() -> String {
    let config = json!({
        "compilerOptions": {
            "target": "ES2022",
            "lib": ["ES2022", "DOM", "DOM.Iterable"],
            "types": ["node", "vite/client"],
            "module": "ESNext",
            "moduleResolution": "Bundler",
            "paths": { "~/*": ["./src/*"] },
            "moduleDetection": "force",
            "jsx": "react-jsx",
            "jsxImportSource": "@kelva/core",
            "verbatimModuleSyntax": true,
            "isolatedModules": true,
            "strict": true,
            "noUncheckedIndexedAccess": true,
            "noImplicitOverride": true,
            "noUnusedLocals": true,
            "noUnusedParameters": true,
            "noFallthroughCasesInSwitch": true,
            "skipLibCheck": true,
            "noEmit": true
        },
        "include": ["src/**/*", "vite.config.ts"]
    });
    format_json(&config)
}

fn render_biome_config(ctx: &TemplateContext<'_>) -> String {
    let mut includes = vec![
        "**",
        "!!**/dist",
        "!!**/node_modules",
        "!!**/pnpm-lock.yaml",
        "!!**/package-lock.json",
        "!!**/yarn.lock",
        "!!**/bun.lock",
    ];
    if ctx.options.layer == ScaffoldLayer::Layer2 {
        if ctx.options.uses_root_package_json() {
            includes.extend(["!!**/gen", "!!**/server/target", "!!**/web/src/rpc.gen.ts"]);
        } else {
            includes.push("!!**/src/rpc.gen.ts");
        }
    }

    let is_tailwind = ctx.options.styling == StylingChoice::Tailwind;
    let domains = if is_tailwind {
        json!({ "types": "all", "tailwind": "all" })
    } else {
        json!({ "types": "all" })
    };

    let mut config = Map::new();
    config.insert(
        "$schema".to_owned(),
        json!(format!(
            "https://biomejs.dev/schemas/{}/schema.json",
            versions::BIOME
        )),
    );
    config.insert(
        "files".to_owned(),
        json!({ "ignoreUnknown": true, "includes": includes }),
    );
    config.insert(
        "formatter".to_owned(),
        json!({
            "enabled": true,
            "indentStyle": "tab",
            "lineWidth": 180,
            "expand": "never",
            "bracketSpacing": true,
            "delimiterSpacing": false,
            "bracketSameLine": true,
            "attributePosition": "auto",
            "trailingNewline": true
        }),
    );
    config.insert(
        "linter".to_owned(),
        json!({
            "enabled": true,
            "domains": domains,
            "rules": {
                "preset": "recommended",
                "style": { "useImportType": { "level": "error", "options": { "style": "separatedType" } } },
                "suspicious": { "noEmptySource": { "level": "warn", "options": { "allowComments": true } } },
                "nursery": { "noDuplicateMapKeys": "error" }
            }
        }),
    );
    config.insert(
        "javascript".to_owned(),
        json!({
            "formatter": {
                "quoteStyle": "single",
                "operatorLinebreak": "after",
                "arrowParentheses": "always",
                "semicolons": "always",
                "trailingCommas": "all"
            }
        }),
    );
    config.insert(
        "json".to_owned(),
        json!({ "formatter": { "expand": "always" } }),
    );
    if is_tailwind {
        config.insert(
            "css".to_owned(),
            json!({ "parser": { "tailwindDirectives": true } }),
        );
    }
    config.insert(
        "assist".to_owned(),
        json!({
            "enabled": true,
            "actions": {
                "source": {
                    "organizeImports": {
                        "level": "on",
                        "options": {
                            "groups": [
                                { "type": true, "source": [":URL:", ":NODE:", ":BUN:", ":PACKAGE_WITH_PROTOCOL:", ":PACKAGE:"] },
                                ":BLANK_LINE:",
                                { "type": false, "source": [":URL:", ":NODE:", ":BUN:", ":PACKAGE_WITH_PROTOCOL:", ":PACKAGE:"] },
                                ":BLANK_LINE:",
                                { "type": true, "source": [":ALIAS:", ":PATH:"] },
                                ":BLANK_LINE:",
                                { "type": false, "source": [":ALIAS:", ":PATH:"] }
                            ]
                        }
                    }
                }
            }
        }),
    );
    format_json(&Value::Object(config))
}

const STYLE_CSS: &str = r#":root {
	color-scheme: light dark;
	font-family: system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
	line-height: 1.5;
}

* {
	box-sizing: border-box;
}

body {
	margin: 0;
	min-height: 100vh;
	background: #0f1115;
	color: #eef1f6;
}

a {
	color: #7cc4ff;
	text-decoration: none;
}

a:hover {
	text-decoration: underline;
}

.app-shell {
	max-width: 820px;
	margin: 0 auto;
	padding: 2rem 1.25rem 3rem;
}

.topbar {
	display: flex;
	align-items: center;
	justify-content: space-between;
	gap: 1rem;
	padding-bottom: 1rem;
	margin-bottom: 1.5rem;
	border-bottom: 1px solid #262b36;
}

.brand {
	font-weight: 700;
	color: #ffffff;
}

.nav-links {
	display: flex;
	gap: 0.75rem;
}

.nav-link {
	padding: 0.35rem 0.65rem;
	border-radius: 6px;
	color: #c5cedb;
}

.nav-link--active {
	background: #1d2738;
	color: #7cc4ff;
}

.card {
	background: #161a22;
	border: 1px solid #262b36;
	border-radius: 10px;
	padding: 1.5rem;
}

.card h1 {
	margin: 0.75rem 0 0.5rem;
}

.muted {
	color: #9aa5b6;
}

.actions-row {
	display: flex;
	flex-wrap: wrap;
	gap: 0.75rem;
	margin-top: 1rem;
}

.btn {
	display: inline-block;
	cursor: pointer;
	font: inherit;
	padding: 0.5rem 0.9rem;
	border-radius: 6px;
	border: 1px solid #354155;
	background: #1e2430;
	color: #eef1f6;
}

.btn:hover {
	background: #273042;
	text-decoration: none;
}

.btn--primary {
	background: #2b6cb0;
	border-color: #3b82f6;
	color: #ffffff;
}

.btn--primary:hover {
	background: #3182ce;
}

.badge {
	display: inline-block;
	padding: 0.2rem 0.55rem;
	border-radius: 999px;
	background: #1d2738;
	color: #7cc4ff;
	font-size: 0.85rem;
	font-weight: 600;
}
"#;

const TAILWIND_CSS: &str = "@import \"tailwindcss\";\n";

pub(crate) fn generate_base_files(ctx: &TemplateContext<'_>) -> Vec<GeneratedFile> {
    let style_css = match ctx.options.styling {
        StylingChoice::Css => STYLE_CSS,
        StylingChoice::Tailwind => TAILWIND_CSS,
    };
    let mut files = vec![
        GeneratedFile {
            path: ".gitignore".to_owned(),
            content: render_gitignore(ctx),
        },
        GeneratedFile {
            path: format!("{}tsconfig.json", ctx.web_prefix),
            content: render_tsconfig(),
        },
        GeneratedFile {
            path: format!("{}src/style.css", ctx.web_prefix),
            content: style_css.to_owned(),
        },
    ];

    if ctx.options.linter == LinterChoice::Biome {
        let biome_path = if ctx.options.uses_root_package_json() {
            "biome.json".to_owned()
        } else {
            format!("{}biome.json", ctx.web_prefix)
        };
        files.push(GeneratedFile {
            path: biome_path,
            content: render_biome_config(ctx),
        });
    }

    files
}
