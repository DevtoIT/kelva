mod capture;
mod diag;
mod graph;
mod lower;
pub mod mdx;
mod routes;
mod schema;
pub mod ts_client;
mod verify;

use std::path::PathBuf;

use kelvac_ir::{
    ClientSplitManifest, DiscoverOutput, IrEnumSchema, IrRpcEndpoint, IrStructSchema,
    IrTupleSchema, IrType, IrUnionSchema, SsrIrModule,
};
use oxc_allocator::Allocator;
use serde::{Deserialize, Serialize};

pub use diag::FrontendDiagnostic;
pub use mdx::{MdxHighlightClasses, MdxHighlightConfig};
pub use ts_client::emit_ts_rpc_client;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompileOptions {
    pub entry: PathBuf,
    #[serde(default)]
    pub tsconfig: Option<PathBuf>,
    #[serde(default)]
    pub chunk_base: String,
    #[serde(default)]
    pub discovered_type_pool: Vec<IrType>,
    #[serde(default)]
    pub discovered_structs: Vec<IrStructSchema>,
    #[serde(default)]
    pub discovered_enums: Vec<IrEnumSchema>,
    #[serde(default)]
    pub discovered_tuples: Vec<IrTupleSchema>,
    #[serde(default)]
    pub discovered_unions: Vec<IrUnionSchema>,
    #[serde(default)]
    pub discovered_rpcs: Vec<IrRpcEndpoint>,
    #[serde(default)]
    pub mdx_highlight: MdxHighlightConfig,
}

impl CompileOptions {
    #[must_use]
    pub fn with_discovered(mut self, discovered: &DiscoverOutput) -> Self {
        self.discovered_type_pool.clone_from(&discovered.type_pool);
        self.discovered_structs.clone_from(&discovered.structs);
        self.discovered_enums.clone_from(&discovered.enums);
        self.discovered_tuples.clone_from(&discovered.tuples);
        self.discovered_unions.clone_from(&discovered.unions);
        self.discovered_rpcs.clone_from(&discovered.rpcs);
        self
    }
}

pub(crate) struct DiscoveredRpcInput<'a> {
    pub(crate) type_pool: &'a [IrType],
    pub(crate) structs: &'a [IrStructSchema],
    pub(crate) enums: &'a [IrEnumSchema],
    pub(crate) tuples: &'a [IrTupleSchema],
    pub(crate) unions: &'a [IrUnionSchema],
    pub(crate) rpcs: &'a [IrRpcEndpoint],
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompileOutput {
    pub ir: SsrIrModule,
    pub manifest: ClientSplitManifest,
    pub diagnostics: Vec<FrontendDiagnostic>,
}

pub fn compile_project(options: &CompileOptions) -> Result<CompileOutput, Vec<FrontendDiagnostic>> {
    let allocator = Allocator::default();
    let (loaded, parsed) = graph::load_and_parse_project_graph(
        &allocator,
        &options.entry,
        options.tsconfig.as_deref(),
        &options.mdx_highlight,
    )?;

    let discovered = DiscoveredRpcInput {
        type_pool: &options.discovered_type_pool,
        structs: &options.discovered_structs,
        enums: &options.discovered_enums,
        tuples: &options.discovered_tuples,
        unions: &options.discovered_unions,
        rpcs: &options.discovered_rpcs,
    };
    let mut diagnostics = Vec::new();
    let (ir, manifest) = lower::lower_graph(
        &loaded,
        &parsed,
        &options.chunk_base,
        &discovered,
        &mut diagnostics,
    );

    if diagnostics.iter().any(FrontendDiagnostic::is_error) {
        return Err(diagnostics);
    }

    Ok(CompileOutput {
        ir,
        manifest,
        diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use kelvac_ir::{IrCacheScope, IrRpcEndpoint, IrStructField, IrStructSchema, IrType, SsrInstr};

    use super::*;

    static NEXT_TEST_DIR: AtomicU64 = AtomicU64::new(1);

    struct TempProject {
        root: PathBuf,
    }

    impl TempProject {
        fn new() -> Self {
            let id = NEXT_TEST_DIR.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir()
                .join(format!("kelvac-frontend-test-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self { root }
        }

        fn write(&self, rel: &str, content: &str) -> PathBuf {
            let path = self.root.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, content).unwrap();
            path
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn collect_action_modifiers(instrs: &[SsrInstr], out: &mut Vec<(String, u8)>) {
        for instr in instrs {
            if let SsrInstr::WriteActionAttr {
                event, modifiers, ..
            } = instr
            {
                out.push((event.clone(), *modifiers));
            }
            instr.visit_children(|child| collect_action_modifiers(child, out));
        }
    }

    #[test]
    fn event_modifiers_form_lowering_and_ts_rpc_client_metadata() {
        let proj = TempProject::new();
        proj.write(
            "src/gen/rpc.gen.ts",
            "export async function saveNote(title: string, count: number): Promise<void> {}\n",
        );
        proj.write(
            "src/routes/index.tsx",
            r#"
import { Form, lazy$, type Component } from '@kelva/core';
import { saveNote } from '../gen/rpc.gen';

export interface HomeProps {
    initialTitle: string;
}

export const Home: Component<HomeProps> = (props) => {
    const onLazy = lazy$(() => {}, { preventDefault: true, self: true });
    return (
        <div>
            <button onClick$prevent$stop={() => {}}>A</button>
            <div onClick$={onLazy}>B</div>
            <Form
                action={saveNote}
                resetOnSuccess
                onSuccess$={(res) => { void res; }}
                onError$={(err) => { void err; }}
            >
                <input name="title" value={props.initialTitle} />
                <button type="submit">Save</button>
            </Form>
        </div>
    );
};
export default Home;
"#,
        );

        let opts = CompileOptions {
            entry: proj.root.join("src/routes"),
            discovered_rpcs: vec![IrRpcEndpoint {
                rpc_id: 0x1234_5678,
                name: "save_note".to_owned(),
                source_file: "src/main.rs".to_owned(),
                source_symbol: Some("crate::save_note".to_owned()),
                params: vec![
                    ("title".to_owned(), IrType::Utf8Str),
                    ("count".to_owned(), IrType::I32),
                ],
                ret_ty: IrType::Unit,
            }],
            ..CompileOptions::default()
        };

        let out = compile_project(&opts).expect("compile_project succeeded");
        for entry in &out.manifest.entries {
            let wrapped = format!("export default ({});", entry.code);
            let alloc = Allocator::default();
            let parsed =
                oxc_parser::Parser::new(&alloc, &wrapped, oxc_span::SourceType::ts()).parse();
            assert_eq!(
                parsed.diagnostics.len(),
                0,
                "invalid TS in synthesized chunk: {}",
                entry.code
            );
        }
        let comp = out.ir.components.iter().find(|c| c.name == "Home").unwrap();

        let mut mods = Vec::new();
        collect_action_modifiers(&comp.body, &mut mods);
        assert!(mods.contains(&("click".to_owned(), 3)));
        assert!(mods.contains(&("click".to_owned(), 5)));
        assert!(mods.contains(&("submit".to_owned(), 1)));

        let unused_struct = IrStructSchema {
            schema_id: 99,
            name: "UnusedLocal".to_owned(),
            byte_size: 8,
            align: 8,
            fields: vec![IrStructField {
                name: "x".to_owned(),
                ty: IrType::Utf8Str,
                byte_offset: 0,
            }],
        };
        let disc = DiscoverOutput {
            type_pool: Vec::new(),
            structs: vec![unused_struct],
            enums: Vec::new(),
            tuples: Vec::new(),
            unions: Vec::new(),
            rpcs: opts.discovered_rpcs.clone(),
            handle_tags: std::collections::BTreeMap::new(),
            rpc_meta: std::collections::BTreeMap::new(),
            files: Vec::new(),
            diagnostics: Vec::new(),
        };
        let ts_client = emit_ts_rpc_client(&disc);
        assert!(ts_client.contains("Promise<void>"));
        assert!(ts_client.contains("saveNote.rpcId = 0x12345678;"));
        assert!(ts_client.contains("saveNote.formPath = '/_kv/rpc?id=12345678';"));
        assert!(ts_client.contains("saveNote.decodeFormData = (fd: FormData):"));
        assert!(!ts_client.contains("interface UnusedLocal"));
    }

    #[test]
    fn transitive_computed_complex_kbp_sets_chunk_flag() {
        let proj = TempProject::new();
        proj.write(
            "src/routes/index.tsx",
            r"
import { computed, signal, type Component } from '@kelva/core';

export interface Item {
    label: string;
}

export interface PageProps {
    items: Item[];
}

export const Page: Component<PageProps> = (props) => {
    const listSig = signal<Item[]>(props.items);
    const countSig = computed(() => listSig.value.length);
    return (
        <div>
            <span>{countSig.value}</span>
            <button onClick$={() => { console.log(countSig.value); }}>Log</button>
        </div>
    );
};
export default Page;
",
        );

        let out = compile_project(&CompileOptions {
            entry: proj.root.join("src/routes"),
            ..CompileOptions::default()
        })
        .expect("compile_project succeeded");

        let lazy_chunks: Vec<_> = out
            .manifest
            .entries
            .iter()
            .filter(|c| c.kind == kelvac_ir::ClientChunkKind::LazyHandler)
            .collect();
        assert_ne!(lazy_chunks.len(), 0);
        assert!(lazy_chunks.iter().all(|c| c.needs_complex_kbp));
    }

    #[test]
    fn parameterized_async_boundary_layout_params_and_route_cache() {
        let proj = TempProject::new();
        proj.write(
            "src/routes/orgs/[orgId]/layout.tsx",
            r"
import { AsyncBoundary, type AsyncComponent, type Component, type KelvaNode } from '@kelva/core';

export interface OrgNavLoaded {
    members: number;
}

export interface OrgNavInput {
    orgSlug: string;
}

export const OrgNav: AsyncComponent<OrgNavLoaded, OrgNavInput> = (props) => (
    <nav>{props.orgSlug}:{props.members}</nav>
);

export interface OrgLayoutProps {
    orgTitle: string;
    children?: KelvaNode;
}

export const OrgLayout: Component<OrgLayoutProps> = (props) => (
    <section>
        <h1>{props.orgTitle}</h1>
        <AsyncBoundary fallback={<p>Loading nav...</p>}>
            <OrgNav orgSlug={props.orgTitle} />
        </AsyncBoundary>
        {props.children}
    </section>
);
export default OrgLayout;
",
        );
        proj.write(
            "src/routes/orgs/[orgId]/items/[itemId]/index.tsx",
            r"
import { AsyncBoundary, type Component } from '@kelva/core';

export const cache = {
    maxAge: 120,
    staleWhileRevalidate: 600,
    clientTtl: 45,
    scope: 'public',
};

export interface DetailCardProps {
    itemId: string;
    summary: string;
}

export const DetailCard: Component<DetailCardProps> = (props) => (
    <article>{props.itemId}:{props.summary}</article>
);

export interface ItemPageProps {
    itemId: string;
}

export const ItemPage: Component<ItemPageProps> = (props) => (
    <main>
        <AsyncBoundary fallback={<p>Loading item...</p>}>
            <DetailCard itemId={props.itemId} />
        </AsyncBoundary>
    </main>
);
export default ItemPage;
",
        );

        let out = compile_project(&CompileOptions {
            entry: proj.root.join("src/routes"),
            ..CompileOptions::default()
        })
        .expect("compile_project succeeded");

        assert_eq!(out.ir.routes.len(), 1);
        let route = &out.ir.routes[0];
        assert_eq!(route.layout_params.len(), 1);
        assert_eq!(route.layout_params[0].len(), 1);
        assert_eq!(route.layout_params[0][0].name, "orgId");
        assert_eq!(route.layout_async_task_ids_by_depth.len(), 1);
        assert_eq!(route.layout_async_task_ids_by_depth[0].len(), 1);
        assert_eq!(route.page_async_task_ids.len(), 1);

        let cache = route.cache.as_ref().expect("route cache discovered");
        assert_eq!(cache.max_age, Some(120));
        assert_eq!(cache.stale_while_revalidate, Some(600));
        assert_eq!(cache.client_ttl, Some(45));
        assert_eq!(cache.scope, Some(IrCacheScope::Public));

        assert_eq!(out.ir.async_tasks.len(), 2);
        for task in &out.ir.async_tasks {
            assert!(task.input_props_type.is_some());
            assert!(task.loaded_props_type.is_some());
        }
    }

    #[test]
    fn ambiguous_unboxed_union_emits_e0201_while_distinct_structs_succeed() {
        let proj_bad = TempProject::new();
        proj_bad.write(
            "src/routes/index.tsx",
            r"
import type { Component, i32, f64 } from '@kelva/core';

export interface BadProps {
    val: i32 | f64;
}

export const Bad: Component<BadProps> = (_props) => <div>bad</div>;
export default Bad;
",
        );

        let errs = compile_project(&CompileOptions {
            entry: proj_bad.root.join("src/routes"),
            ..CompileOptions::default()
        })
        .expect_err("i32 | f64 union must emit E0201");
        assert!(errs.iter().any(|d| d.code == "E0201"));

        let proj_ok = TempProject::new();
        proj_ok.write(
            "src/routes/index.tsx",
            r"
import type { Component } from '@kelva/core';

export interface Alpha {
    alphaKey: string;
}

export interface Beta {
    betaCount: number;
}

export interface GoodProps {
    item: Alpha | Beta | [string, number] | string[];
}

export const Good: Component<GoodProps> = (_props) => <div>ok</div>;
export default Good;
",
        );

        let s1 = IrStructSchema {
            schema_id: 10,
            name: "Alpha".to_owned(),
            byte_size: 8,
            align: 8,
            fields: vec![IrStructField {
                name: "alphaKey".to_owned(),
                ty: IrType::Utf8Str,
                byte_offset: 0,
            }],
        };
        let out = compile_project(&CompileOptions {
            entry: proj_ok.root.join("src/routes"),
            discovered_structs: vec![s1],
            ..CompileOptions::default()
        })
        .expect("disambiguated union compiles");
        assert_ne!(out.ir.unions.len(), 0);
    }
}
