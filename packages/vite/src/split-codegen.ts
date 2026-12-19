import * as path from 'node:path';

import type { ComponentSignalSlot, EntryCodeInfo, InlinedFunctionInfo, ParsedSourceInfo, SourceImportBinding } from './split-analyze';
import type { ClientChunkEntry, ClientRefBinding, ManifestImport } from './split-manifest';

import {
	analyzeEntryCode,
	buildSignalSlotsFromManifest,
	entryHasManifestMetadata,
	findEnclosingSignalSlots,
	KELVA_LOWERED_INTRINSICS,
	parseSourceFileInfo,
	resolveSourcePath,
} from './split-analyze';
import { VALID_IDENTIFIER_RE } from './split-manifest';
import { toPosixPath } from './utils';

type KbpHelperName = 'ensureKbpRuntime' | 'resolveComponentScope' | 'createSignalProxy' | 'createReadonlySignal' | 'createStoreProxy' | 'createEffectHook';
type DomHelperName = 'resolveRef' | 'ensureMountScope' | 'resolveMountLocal';

const KBP_HELPER_ALIASES: Record<KbpHelperName, string> = {
	ensureKbpRuntime: '__initKbp',
	resolveComponentScope: '__resolveComponentScope',
	createSignalProxy: '__createSignalProxy',
	createReadonlySignal: '__createReadonlySignal',
	createStoreProxy: '__createStoreProxy',
	createEffectHook: '__createEffectHook',
};

const DOM_HELPER_ALIASES: Record<DomHelperName, string> = { resolveRef: '__resolveRef', ensureMountScope: '__ensureMountScope', resolveMountLocal: '__resolveMountLocal' };

function uniqueBy<T>(items: readonly T[] | undefined, getKey: (item: T) => string, predicate?: (item: T) => boolean): T[] {
	if (items === undefined || items.length === 0) {
		return [];
	}
	const seen = new Set<string>();
	const out: T[] = [];
	for (const item of items) {
		if (predicate !== undefined && !predicate(item)) {
			continue;
		}
		const key = getKey(item);
		if (!seen.has(key)) {
			seen.add(key);
			out.push(item);
		}
	}
	return out;
}

function mapManifestImports(rawImports: readonly ManifestImport[], absSource: string | null): SourceImportBinding[] {
	const sourceDir = absSource !== null ? path.dirname(absSource) : null;
	const out: SourceImportBinding[] = [];
	for (const imp of rawImports) {
		if (imp.source === '@kelva/core' && !imp.is_default && !imp.is_namespace && KELVA_LOWERED_INTRINSICS.has(imp.imported)) {
			continue;
		}
		const resolvedSource = imp.source.startsWith('.') && sourceDir !== null ? toPosixPath(path.resolve(sourceDir, imp.source)) : imp.source;
		const kind: SourceImportBinding['kind'] = imp.is_namespace ? 'namespace' : imp.is_default ? 'default' : 'named';
		out.push({ kind, local: imp.local, imported: imp.imported, source: resolvedSource });
	}
	return out;
}

function canInlineFunction(
	fn: InlinedFunctionInfo | null,
	wrapperParams: readonly string[],
	wrapperIsAsync: boolean,
	reservedNames: ReadonlySet<string>,
): fn is InlinedFunctionInfo {
	if (fn === null) {
		return false;
	}
	if (fn.isAsync && !wrapperIsAsync) {
		return false;
	}
	if (fn.params.length > wrapperParams.length) {
		return false;
	}
	const seenParams = new Set<string>();
	for (let i = 0; i < fn.params.length; i += 1) {
		const p = fn.params[i];
		const wp = wrapperParams[i];
		if (p === undefined || wp === undefined || seenParams.has(p)) {
			return false;
		}
		seenParams.add(p);
		if (p !== wp) {
			if (reservedNames.has(p) || wrapperParams.includes(p)) {
				return false;
			}
		}
	}
	for (const decl of fn.topLevelDecls) {
		if (reservedNames.has(decl) || wrapperParams.includes(decl) || seenParams.has(decl)) {
			return false;
		}
	}
	return true;
}

function emitIndentedBlock(body: string[], text: string, indent: string): void {
	if (text.length === 0) {
		return;
	}
	for (const line of text.split('\n')) {
		body.push(`${indent}${line}`);
	}
}

function emitFunctionBody(
	body: string[],
	codeInfo: EntryCodeInfo,
	trimmedCode: string,
	wrapperParams: readonly string[],
	wrapperIsAsync: boolean,
	reservedNames: ReadonlySet<string>,
	indent: string,
	awaitInTryFinally: boolean,
): void {
	const awaitPrefix = wrapperIsAsync && awaitInTryFinally ? 'await ' : '';
	if (canInlineFunction(codeInfo.inlinedFn, wrapperParams, wrapperIsAsync, reservedNames)) {
		const fn = codeInfo.inlinedFn;
		for (let i = 0; i < fn.params.length; i += 1) {
			const p = fn.params[i];
			const wp = wrapperParams[i];
			if (p !== undefined && wp !== undefined && p !== wp) {
				body.push(`${indent}const ${p} = ${wp};`);
			}
		}
		if (fn.isExpressionBody) {
			body.push(`${indent}return ${awaitPrefix}(${fn.body});`);
		} else {
			emitIndentedBlock(body, fn.body, indent);
		}
		return;
	}
	const callAwait = wrapperIsAsync ? 'await ' : '';
	const invokeExpr = codeInfo.isFunctionExpr ? `${callAwait}(${trimmedCode})(${wrapperParams.join(', ')})` : `(${trimmedCode})`;
	body.push(`${indent}return ${invokeExpr};`);
}

function emitMountScopeBody(
	body: string[],
	usesMountScope: boolean,
	locals: readonly string[],
	mountScopeExpr: string,
	emitInner: (indent: string, inTryFinally: boolean) => void,
): void {
	if (usesMountScope && locals.length > 0) {
		body.push(`\tconst __mountScope = ${mountScopeExpr};`);
		for (const local of locals) {
			body.push(`\tlet ${local} = __mountScope !== undefined && __mountScope !== null && typeof __mountScope === 'object' ? __mountScope[${JSON.stringify(local)}] : undefined;`);
		}
		body.push('\ttry {');
		emitInner('\t\t', true);
		body.push('\t} finally {');
		body.push("\t\tif (__mountScope !== undefined && __mountScope !== null && typeof __mountScope === 'object') {");
		for (const local of locals) {
			body.push(`\t\t\t__mountScope[${JSON.stringify(local)}] = ${local};`);
		}
		body.push('\t\t}');
		body.push('\t}');
		return;
	}
	emitInner('\t', false);
}

export async function generateChunkModule(
	entries: readonly ClientChunkEntry[],
	searchRoots: readonly string[],
	sourceCache: Map<string, ParsedSourceInfo | null>,
): Promise<string> {
	const lines: string[] = [];
	const initLines: string[] = [];
	const neededKbpHelpers = new Set<KbpHelperName>();
	const neededDomHelpers = new Set<DomHelperName>();
	let needsKbpRuntime = false;
	let needsComplexKbp = false;
	let needsSchemas = false;
	const entryAnalyses = entries.map((entry) => analyzeEntryCode(entry.code));

	const resolvedImports = new Map<string, SourceImportBinding>();
	const usedTopLevelLocals = new Set<string>();
	const entryImportAliases: Array<Array<{ readonly local: string; readonly topLevel: string }>> = [];
	const entrySignalSlots: Map<number, ComponentSignalSlot>[] = [];
	let aliasCounter = 0;

	for (let idx = 0; idx < entries.length; idx += 1) {
		const entry = entries[idx];
		const analysis = entryAnalyses[idx];
		if (entry === undefined || analysis === undefined) {
			entrySignalSlots.push(new Map());
			entryImportAliases.push([]);
			continue;
		}

		const absSource = resolveSourcePath(entry.source_file, searchRoots);
		const hasManifestMeta = entryHasManifestMetadata(entry);
		let sourceInfo: ParsedSourceInfo | null = null;

		if (!hasManifestMeta && absSource !== null) {
			if (sourceCache.has(absSource)) {
				sourceInfo = sourceCache.get(absSource) ?? null;
			} else {
				sourceInfo = await parseSourceFileInfo(absSource);
				sourceCache.set(absSource, sourceInfo);
			}
		}

		const signalSlotMap =
			entry.signal_names !== undefined || entry.store_bindings !== undefined
				? buildSignalSlotsFromManifest(entry)
				: findEnclosingSignalSlots(sourceInfo, entry.span_start, entry.span_end);
		entrySignalSlots.push(signalSlotMap);

		const candidateImports = entry.imports !== undefined ? mapManifestImports(entry.imports, absSource) : (sourceInfo?.imports ?? []);
		const aliases: Array<{ readonly local: string; readonly topLevel: string }> = [];
		for (const binding of candidateImports) {
			if (entry.imports === undefined && !analysis.identifiers.has(binding.local)) {
				continue;
			}
			const importKey = `${binding.source}\0${binding.kind}\0${binding.imported}`;
			let existing = resolvedImports.get(importKey);
			if (existing === undefined) {
				let topLevel = binding.local;
				if (usedTopLevelLocals.has(topLevel)) {
					aliasCounter += 1;
					topLevel = `__imp_${aliasCounter}_${binding.local}`;
				}
				usedTopLevelLocals.add(topLevel);
				existing = { ...binding, local: topLevel };
				resolvedImports.set(importKey, existing);
			}
			if (existing.local !== binding.local) {
				aliases.push({ local: binding.local, topLevel: existing.local });
			}
		}
		entryImportAliases.push(aliases);
	}

	const importsBySource = new Map<string, SourceImportBinding[]>();
	for (const binding of resolvedImports.values()) {
		let group = importsBySource.get(binding.source);
		if (group === undefined) {
			group = [];
			importsBySource.set(binding.source, group);
		}
		group.push(binding);
	}

	for (const [source, bindings] of importsBySource) {
		const defaultBinding = bindings.find((b) => b.kind === 'default');
		const namespaceBinding = bindings.find((b) => b.kind === 'namespace');
		const namedBindings = bindings.filter((b) => b.kind === 'named');

		if (namespaceBinding !== undefined) {
			lines.push(`import * as ${namespaceBinding.local} from ${JSON.stringify(source)};`);
		}
		if (defaultBinding !== undefined || namedBindings.length > 0) {
			const clauses: string[] = [];
			if (defaultBinding !== undefined) {
				clauses.push(defaultBinding.local);
			}
			if (namedBindings.length > 0) {
				const specs = namedBindings.map((b) => (b.imported === b.local ? b.local : `${b.imported} as ${b.local}`));
				clauses.push(`{ ${specs.join(', ')} }`);
			}
			lines.push(`import ${clauses.join(', ')} from ${JSON.stringify(source)};`);
		}
	}

	const moduleDeclsByKey = new Map<string, { readonly sourceFile: string; readonly spanStart: number; readonly code: string }>();
	for (const entry of entries) {
		if (entry.module_decls === undefined) {
			continue;
		}
		for (const decl of entry.module_decls) {
			const key = `${entry.source_file}\0${decl.span_start}`;
			if (!moduleDeclsByKey.has(key)) {
				moduleDeclsByKey.set(key, { sourceFile: entry.source_file, spanStart: decl.span_start, code: decl.code });
			}
		}
	}
	if (moduleDeclsByKey.size > 0) {
		const sortedDecls = Array.from(moduleDeclsByKey.values()).sort((a, b) => {
			if (a.sourceFile !== b.sourceFile) {
				return a.sourceFile.localeCompare(b.sourceFile);
			}
			return a.spanStart - b.spanStart;
		});
		for (const decl of sortedDecls) {
			lines.push(decl.code);
		}
	}

	const fnBlocks: string[] = [];

	function emitStoreProxies(
		body: string[],
		storeFields: Map<string, Array<{ readonly fieldName: string; readonly sigVar: string }>>,
		excludedNames: ReadonlySet<string>,
		declaredNames: Set<string>,
	): void {
		for (const [storeName, fields] of storeFields) {
			if (!VALID_IDENTIFIER_RE.test(storeName) || excludedNames.has(storeName) || fields.length === 0) {
				continue;
			}
			neededKbpHelpers.add('createStoreProxy');
			declaredNames.add(storeName);
			const props = fields.map((f) => `${JSON.stringify(f.fieldName)}: ${f.sigVar}`).join(', ');
			body.push(`\tconst ${storeName} = __createStoreProxy({ ${props} });`);
		}
	}

	function emitSignalAndStoreBindings(
		body: string[],
		sigIndices: readonly number[],
		signalSlots: Map<number, ComponentSignalSlot>,
		excludedNames: ReadonlySet<string>,
		declaredNames: Set<string>,
		emitSignalDecl: (sigIdx: number, depIdx: number) => void,
	): void {
		const storeFields = new Map<string, Array<{ readonly fieldName: string; readonly sigVar: string }>>();
		for (let depIdx = 0; depIdx < sigIndices.length; depIdx += 1) {
			const sigIdx = sigIndices[depIdx];
			if (sigIdx === undefined) {
				continue;
			}
			declaredNames.add(`__sig_${sigIdx}`);
			emitSignalDecl(sigIdx, depIdx);
			const slot = signalSlots.get(sigIdx);
			if (slot?.kind === 'signal' && VALID_IDENTIFIER_RE.test(slot.name) && !excludedNames.has(slot.name)) {
				declaredNames.add(slot.name);
				body.push(`\tconst ${slot.name} = __sig_${sigIdx};`);
			} else if (slot?.kind === 'store') {
				let list = storeFields.get(slot.storeName);
				if (list === undefined) {
					list = [];
					storeFields.set(slot.storeName, list);
				}
				list.push({ fieldName: slot.fieldName, sigVar: `__sig_${sigIdx}` });
			}
		}
		emitStoreProxies(body, storeFields, excludedNames, declaredNames);
	}

	function emitCtxSignalBindings(
		body: string[],
		sigIndices: readonly number[],
		signalSlots: Map<number, ComponentSignalSlot>,
		excludedNames: ReadonlySet<string>,
		declaredNames: Set<string>,
	): void {
		if (sigIndices.length === 0) {
			return;
		}
		neededKbpHelpers.add('resolveComponentScope');
		neededKbpHelpers.add('createSignalProxy');
		declaredNames.add('__compScope');
		body.push('\tconst __compScope = __resolveComponentScope(ctx.readScope, ctx.scopeId);');
		emitSignalAndStoreBindings(body, sigIndices, signalSlots, excludedNames, declaredNames, (sigIdx) => {
			body.push(
				`\tconst __sig_${sigIdx} = __compScope !== null && __compScope.sigIds[${sigIdx}] !== undefined ? __createSignalProxy(ctx, __compScope.sigIds[${sigIdx}]) : undefined;`,
			);
		});
	}

	function emitRefBindings(body: string[], refBindings: readonly ClientRefBinding[], declaredNames: Set<string>): void {
		if (refBindings.length === 0) {
			return;
		}
		neededDomHelpers.add('resolveRef');
		for (const binding of refBindings) {
			declaredNames.add(binding.ref_name);
			const userIdArg = binding.has_user_id && binding.user_id ? JSON.stringify(binding.user_id) : 'null';
			body.push(`\tconst ${binding.ref_name} = { get value() { return __resolveRef(ctx, ${JSON.stringify(binding.ref_name)}, ${userIdArg}); } };`);
		}
	}

	for (let i = 0; i < entries.length; i += 1) {
		const entry = entries[i];
		const codeInfo = entryAnalyses[i];
		const signalSlots = entrySignalSlots[i] ?? new Map<number, ComponentSignalSlot>();
		const importAliases = entryImportAliases[i] ?? [];
		if (entry === undefined || codeInfo === undefined) {
			continue;
		}

		const declaredNames = new Set<string>();
		const emitImportAliases = (body: string[]): void => {
			for (const alias of importAliases) {
				declaredNames.add(alias.local);
				body.push(`\tconst ${alias.local} = ${alias.topLevel};`);
			}
		};

		const sigIndices = [...new Set(entry.captured_signals)];
		if (
			sigIndices.length > 0 ||
			entry.kind === 'computed_fn' ||
			entry.kind === 'structural_block' ||
			entry.kind === 'effect_hook' ||
			entry.uses_kbp_runtime === true ||
			codeInfo.usesKbpMemberAccess
		) {
			needsKbpRuntime = true;
		}
		if (entry.needs_complex_kbp === true) {
			needsComplexKbp = true;
			needsKbpRuntime = true;
		}
		if (entry.needs_schemas === true) {
			needsSchemas = true;
		}

		const refBindings = uniqueBy(
			entry.ref_bindings,
			(r) => r.ref_name,
			(r) => VALID_IDENTIFIER_RE.test(r.ref_name),
		);
		const refNameSet = new Set(refBindings.map((r) => r.ref_name));
		const locals = uniqueBy(
			entry.captured_locals,
			(name) => name,
			(name) => VALID_IDENTIFIER_RE.test(name) && !refNameSet.has(name),
		);
		for (const local of locals) {
			declaredNames.add(local);
		}
		const excludedSignalNames = new Set<string>([...locals, ...refNameSet]);
		const trimmedCode = entry.code.trim();
		const asyncPrefix = entry.is_async ? 'async ' : '';
		const hasMountLocals = entry.uses_mount_scope && locals.length > 0;
		if (hasMountLocals) {
			declaredNames.add('__mountScope');
		}

		if (entry.kind === 'lazy_handler') {
			const body: string[] = [];
			emitImportAliases(body);
			emitCtxSignalBindings(body, sigIndices, signalSlots, excludedSignalNames, declaredNames);
			emitRefBindings(body, refBindings, declaredNames);
			emitMountScopeBody(body, entry.uses_mount_scope, locals, 'ctx.mountNodeId >= 0 ? ctx.runtime.scopes.get(ctx.mountNodeId) : ctx.scope', (indent, inTryFinally) => {
				emitFunctionBody(body, codeInfo, trimmedCode, ['event', 'ctx'], entry.is_async, declaredNames, indent, inTryFinally);
			});
			fnBlocks.push(`export ${asyncPrefix}function ${entry.symbol}(event, ctx) {\n${body.join('\n')}\n}`);
			continue;
		}

		if (entry.kind === 'mount_hook') {
			const body: string[] = [];
			emitImportAliases(body);
			if (hasMountLocals) {
				neededDomHelpers.add('ensureMountScope');
				body.push('\tconst __mountScope = __ensureMountScope(ctx);');
			}
			emitCtxSignalBindings(body, sigIndices, signalSlots, excludedSignalNames, declaredNames);
			emitRefBindings(body, refBindings, declaredNames);
			if (hasMountLocals) {
				neededDomHelpers.add('resolveMountLocal');
				for (const local of locals) {
					body.push(`\tlet ${local} = __resolveMountLocal(el, __mountScope, ${JSON.stringify(local)});`);
				}
				body.push('\ttry {');
				emitFunctionBody(body, codeInfo, trimmedCode, ['el', 'ctx'], entry.is_async, declaredNames, '\t\t', true);
				body.push('\t} finally {');
				for (const local of locals) {
					body.push(`\t\t__mountScope[${JSON.stringify(local)}] = ${local};`);
				}
				body.push('\t}');
			} else {
				emitFunctionBody(body, codeInfo, trimmedCode, ['el', 'ctx'], entry.is_async, declaredNames, '\t', false);
			}
			fnBlocks.push(`export ${asyncPrefix}function ${entry.symbol}(el, ctx) {\n${body.join('\n')}\n}`);
			continue;
		}

		if (entry.kind === 'effect_hook') {
			const body: string[] = [];
			emitImportAliases(body);
			neededKbpHelpers.add('createEffectHook');
			declaredNames.add('__depSigIds');
			if (hasMountLocals) {
				neededDomHelpers.add('ensureMountScope');
				body.push('\tconst __mountScope = __ensureMountScope(ctx);');
			}
			emitCtxSignalBindings(body, sigIndices, signalSlots, excludedSignalNames, declaredNames);
			emitRefBindings(body, refBindings, declaredNames);
			if (hasMountLocals) {
				neededDomHelpers.add('resolveMountLocal');
				for (const local of locals) {
					body.push(`\tlet ${local} = __resolveMountLocal(el, __mountScope, ${JSON.stringify(local)});`);
				}
			}
			if (sigIndices.length > 0) {
				const depExprs = sigIndices.map((idx) => `__compScope?.sigIds[${idx}]`).join(', ');
				body.push(`\tconst __depSigIds = [${depExprs}].filter((id) => typeof id === 'number');`);
			} else {
				body.push('\tconst __depSigIds = [];');
			}
			body.push('\treturn __createEffectHook(ctx.runtime, __depSigIds, () => {');
			if (hasMountLocals) {
				body.push('\t\ttry {');
				emitFunctionBody(body, codeInfo, trimmedCode, ['el', 'ctx'], false, declaredNames, '\t\t\t', false);
				body.push('\t\t} finally {');
				for (const local of locals) {
					body.push(`\t\t\t__mountScope[${JSON.stringify(local)}] = ${local};`);
				}
				body.push('\t\t}');
			} else {
				emitFunctionBody(body, codeInfo, trimmedCode, ['el', 'ctx'], false, declaredNames, '\t\t', false);
			}
			body.push('\t});');
			fnBlocks.push(`export function ${entry.symbol}(el, ctx) {\n${body.join('\n')}\n}`);
			continue;
		}

		if (entry.kind === 'computed_fn') {
			const body: string[] = [];
			emitImportAliases(body);
			if (sigIndices.length > 0) {
				neededKbpHelpers.add('createReadonlySignal');
				emitSignalAndStoreBindings(body, sigIndices, signalSlots, new Set(), declaredNames, (sigIdx, depIdx) => {
					body.push(`\tconst __sig_${sigIdx} = depSigIds[${depIdx}] !== undefined ? __createReadonlySignal(readSignal, depSigIds[${depIdx}]) : undefined;`);
				});
			}
			emitFunctionBody(body, codeInfo, trimmedCode, ['readSignal', 'depSigIds', 'runtime'], false, declaredNames, '\t', false);
			fnBlocks.push(`export function ${entry.symbol}(readSignal, depSigIds, runtime) {\n${body.join('\n')}\n}`);
			continue;
		}

		if (entry.kind === 'structural_block') {
			const body: string[] = [];
			emitImportAliases(body);
			if (sigIndices.length > 0) {
				neededKbpHelpers.add('resolveComponentScope');
				neededKbpHelpers.add('createSignalProxy');
				declaredNames.add('__rt');
				declaredNames.add('__frameId');
				declaredNames.add('__compScope');
				body.push('\tconst __rt = ctx.runtime;');
				body.push('\tconst __frameId = ctx.frame?.frameId ?? 0;');
				body.push('\tconst __compScope = __resolveComponentScope(ctx.readScope ?? __rt?.readScope, ctx.scopeId);');
				emitSignalAndStoreBindings(body, sigIndices, signalSlots, excludedSignalNames, declaredNames, (sigIdx) => {
					declaredNames.add(`__sigId_${sigIdx}`);
					body.push(
						`\tconst __sigId_${sigIdx} = __compScope !== null && __compScope.sigIds[${sigIdx}] !== undefined ? __compScope.sigIds[${sigIdx}] : ((__frameId << 16) | ${sigIdx});`,
					);
					body.push(`\tconst __sig_${sigIdx} = __rt !== undefined ? __createSignalProxy(__rt, __sigId_${sigIdx}) : undefined;`);
				});
			}
			emitRefBindings(body, refBindings, declaredNames);
			emitMountScopeBody(body, entry.uses_mount_scope, locals, 'ctx.mountNodeId >= 0 ? ctx.runtime?.scopes?.get(ctx.mountNodeId) : ctx.scope', (indent, inTryFinally) => {
				emitFunctionBody(body, codeInfo, trimmedCode, ['value', 'anchor', 'ctx'], false, declaredNames, indent, inTryFinally);
			});
			fnBlocks.push(`export function ${entry.symbol}(value, anchor, ctx) {\n${body.join('\n')}\n}`);
		}
	}

	const coreImports: string[] = [];
	if (needsKbpRuntime) {
		neededKbpHelpers.add('ensureKbpRuntime');
		initLines.push('__initKbp();');
	}
	if (neededKbpHelpers.size > 0) {
		const specs = Array.from(neededKbpHelpers)
			.sort((a, b) => a.localeCompare(b))
			.map((name) => `${name} as ${KBP_HELPER_ALIASES[name]}`);
		coreImports.push(`import { ${specs.join(', ')} } from '@kelva/core/chunk-helpers';`);
	}
	if (neededDomHelpers.size > 0) {
		const specs = Array.from(neededDomHelpers)
			.sort((a, b) => a.localeCompare(b))
			.map((name) => `${name} as ${DOM_HELPER_ALIASES[name]}`);
		coreImports.push(`import { ${specs.join(', ')} } from '@kelva/core/dom-helpers';`);
	}
	if (needsComplexKbp) {
		coreImports.push("import { installKbpDecoder as __initDec } from '@kelva/core/kbp';");
		initLines.push('__initDec();');
	}
	if (needsSchemas) {
		coreImports.push("import 'virtual:kelva/schemas';");
	}
	if (coreImports.length > 0) {
		lines.unshift(...coreImports);
	}

	const sections: string[] = [];
	if (lines.length > 0) {
		sections.push(lines.join('\n'));
	}
	if (initLines.length > 0) {
		sections.push(initLines.join('\n'));
	}
	sections.push(fnBlocks.join('\n\n'));
	return `${sections.join('\n\n')}\n`;
}
