import * as fs from 'node:fs';
import * as path from 'node:path';
import { parseAst } from 'rolldown/parseAst';

import type { AstNode } from './ast';
import type { ClientChunkEntry } from './split-manifest';

import { isAstNode, unwrapExpression, walkAstChildren } from './ast';
import { compileKelvaMdx } from './mdx';
import { toPosixPath } from './utils';

export interface SourceImportBinding {
	readonly kind: 'default' | 'named' | 'namespace';
	readonly local: string;
	readonly imported: string;
	readonly source: string;
}

export type ComponentSignalSlot = { readonly kind: 'signal'; readonly name: string } | { readonly kind: 'store'; readonly storeName: string; readonly fieldName: string };

export interface ComponentSignalMap {
	readonly start: number;
	readonly end: number;
	readonly slots: readonly ComponentSignalSlot[];
}

export interface ParsedSourceInfo {
	readonly imports: readonly SourceImportBinding[];
	readonly components: readonly ComponentSignalMap[];
	readonly isMdx: boolean;
}

export interface InlinedFunctionInfo {
	readonly isAsync: boolean;
	readonly params: readonly string[];
	readonly body: string;
	readonly isExpressionBody: boolean;
	readonly topLevelDecls: ReadonlySet<string>;
}

export interface EntryCodeInfo {
	readonly isFunctionExpr: boolean;
	readonly identifiers: ReadonlySet<string>;
	readonly usesKbpMemberAccess: boolean;
	readonly inlinedFn: InlinedFunctionInfo | null;
}

export const KELVA_LOWERED_INTRINSICS = new Set(['signal', 'store', 'computed', 'ref', 'onMountClient', 'effectClient', 'lazy$']);
const KBP_RUNTIME_MEMBERS = new Set(['readSignal', 'writeSignal', 'readScope', 'pushFrame', 'decodeB85']);

function getCalleeIdentifier(callNode: AstNode): string | null {
	const callee = callNode.callee;
	if (!isAstNode(callee)) {
		return null;
	}
	if (callee.type === 'Identifier' && typeof callee.name === 'string') {
		return callee.name;
	}
	return null;
}

function collectAstIdentifiers(root: AstNode, out: Set<string>): void {
	function walkIds(node: AstNode): void {
		if ((node.type === 'Identifier' || node.type === 'JSXIdentifier') && typeof node.name === 'string') {
			out.add(node.name);
			return;
		}
		if (node.type === 'MemberExpression') {
			if (isAstNode(node.object)) {
				walkIds(node.object);
			}
			if (node.computed === true && isAstNode(node.property)) {
				walkIds(node.property);
			}
			return;
		}
		if (node.type === 'Property' || node.type === 'ObjectProperty') {
			if (node.computed === true && isAstNode(node.key)) {
				walkIds(node.key);
			}
			if (isAstNode(node.value)) {
				walkIds(node.value);
			}
			return;
		}
		walkAstChildren(node, walkIds);
	}

	walkIds(root);
}

function topoSortComputedNames(computeds: readonly { readonly name: string; readonly init: AstNode }[]): string[] {
	if (computeds.length <= 1) {
		return computeds.map((c) => c.name);
	}

	const computedSet = new Set(computeds.map((c) => c.name));
	const inDegree = new Map<string, number>();
	const dependents = new Map<string, string[]>();

	for (const c of computeds) {
		inDegree.set(c.name, 0);
		dependents.set(c.name, []);
	}

	for (const c of computeds) {
		const refs = new Set<string>();
		collectAstIdentifiers(c.init, refs);
		for (const ref of refs) {
			if (ref !== c.name && computedSet.has(ref)) {
				inDegree.set(c.name, (inDegree.get(c.name) ?? 0) + 1);
				dependents.get(ref)?.push(c.name);
			}
		}
	}

	const queue: string[] = [];
	for (const c of computeds) {
		if ((inDegree.get(c.name) ?? 0) === 0) {
			queue.push(c.name);
		}
	}

	const ordered: string[] = [];
	let head = 0;
	while (head < queue.length) {
		const current = queue[head++];
		if (current === undefined) {
			continue;
		}
		ordered.push(current);
		for (const dep of dependents.get(current) ?? []) {
			const nextDeg = (inDegree.get(dep) ?? 1) - 1;
			inDegree.set(dep, nextDeg);
			if (nextDeg === 0) {
				queue.push(dep);
			}
		}
	}

	if (ordered.length < computeds.length) {
		const seen = new Set(ordered);
		for (const c of computeds) {
			if (!seen.has(c.name)) {
				ordered.push(c.name);
			}
		}
	}

	return ordered;
}

function getStaticPropertyKeyName(key: unknown, computed: boolean): string | null {
	if (computed || !isAstNode(key)) {
		return null;
	}
	if (key.type === 'Identifier' && typeof key.name === 'string') {
		return key.name;
	}
	if ((key.type === 'Literal' || key.type === 'StringLiteral') && typeof key.value === 'string') {
		return key.value;
	}
	return null;
}

function collectComponentSignals(
	fnNode: AstNode,
	signalLocalNames: ReadonlySet<string>,
	storeLocalNames: ReadonlySet<string>,
	computedLocalNames: ReadonlySet<string>,
): ComponentSignalMap | null {
	const body = fnNode.body;
	if (!isAstNode(body) || body.type !== 'BlockStatement' || !Array.isArray(body.body)) {
		return null;
	}

	const slots: ComponentSignalSlot[] = [];
	const computeds: { readonly name: string; readonly init: AstNode }[] = [];

	for (const stmt of body.body) {
		if (!isAstNode(stmt) || stmt.type !== 'VariableDeclaration' || !Array.isArray(stmt.declarations)) {
			continue;
		}
		for (const decl of stmt.declarations) {
			if (!isAstNode(decl) || !isAstNode(decl.id) || decl.id.type !== 'Identifier' || typeof decl.id.name !== 'string') {
				continue;
			}
			const init = isAstNode(decl.init) ? unwrapExpression(decl.init) : null;
			if (init === null || init.type !== 'CallExpression') {
				continue;
			}
			const calleeName = getCalleeIdentifier(init);
			if (calleeName === null) {
				continue;
			}
			if (signalLocalNames.has(calleeName)) {
				slots.push({ kind: 'signal', name: decl.id.name });
			} else if (storeLocalNames.has(calleeName)) {
				const args = init.arguments;
				const firstArg = Array.isArray(args) && isAstNode(args[0]) ? unwrapExpression(args[0]) : null;
				if (firstArg !== null && firstArg.type === 'ObjectExpression' && Array.isArray(firstArg.properties)) {
					for (const prop of firstArg.properties) {
						if (!isAstNode(prop) || (prop.type !== 'Property' && prop.type !== 'ObjectProperty')) {
							continue;
						}
						const fieldName = getStaticPropertyKeyName(prop.key, prop.computed === true);
						if (fieldName !== null) {
							slots.push({ kind: 'store', storeName: decl.id.name, fieldName });
						}
					}
				}
			} else if (computedLocalNames.has(calleeName)) {
				computeds.push({ name: decl.id.name, init });
			}
		}
	}

	for (const name of topoSortComputedNames(computeds)) {
		slots.push({ kind: 'signal', name });
	}

	return { start: fnNode.start, end: fnNode.end, slots };
}

export function entryHasManifestMetadata(entry: ClientChunkEntry): boolean {
	return entry.signal_names !== undefined || entry.store_bindings !== undefined || entry.imports !== undefined;
}

export function buildSignalSlotsFromManifest(entry: ClientChunkEntry): Map<number, ComponentSignalSlot> {
	const map = new Map<number, ComponentSignalSlot>();
	if (entry.signal_names !== undefined) {
		for (let i = 0; i < entry.signal_names.length; i += 1) {
			const name = entry.signal_names[i];
			const slotIdx = entry.captured_signals[i];
			if (name !== undefined && name.length > 0 && slotIdx !== undefined) {
				map.set(slotIdx, { kind: 'signal', name });
			}
		}
	}
	if (entry.store_bindings !== undefined) {
		for (const sb of entry.store_bindings) {
			for (const [fieldName, slotIdx] of sb.fields) {
				map.set(slotIdx, { kind: 'store', storeName: sb.name, fieldName });
			}
		}
	}
	return map;
}

export async function parseSourceFileInfo(absFile: string): Promise<ParsedSourceInfo | null> {
	if (!fs.existsSync(absFile)) {
		return null;
	}
	const rawText = fs.readFileSync(absFile, 'utf8');
	const isMdx = absFile.endsWith('.mdx');
	let sourceText = rawText;
	if (isMdx) {
		try {
			sourceText = (await compileKelvaMdx(rawText, absFile)).code;
		} catch {
			return null;
		}
	}
	const lang = isMdx ? 'tsx' : absFile.endsWith('.jsx') ? 'jsx' : absFile.endsWith('.ts') ? 'ts' : absFile.endsWith('.js') ? 'js' : 'tsx';

	let program: AstNode;
	try {
		program = parseAst(sourceText, { lang, preserveParens: false }, absFile) as unknown as AstNode;
	} catch {
		return null;
	}

	const imports: SourceImportBinding[] = [];
	const signalLocalNames = new Set<string>(['signal']);
	const storeLocalNames = new Set<string>(['store']);
	const computedLocalNames = new Set<string>(['computed']);
	const sourceDir = path.dirname(absFile);

	if (Array.isArray(program.body)) {
		for (const stmt of program.body) {
			if (!isAstNode(stmt) || stmt.type !== 'ImportDeclaration' || stmt.importKind === 'type') {
				continue;
			}
			const rawSource = isAstNode(stmt.source) && typeof stmt.source.value === 'string' ? stmt.source.value : null;
			if (rawSource === null || !Array.isArray(stmt.specifiers)) {
				continue;
			}
			const resolvedSource = rawSource.startsWith('.') ? toPosixPath(path.resolve(sourceDir, rawSource)) : rawSource;
			const isKelvaCore = rawSource === '@kelva/core';

			for (const spec of stmt.specifiers) {
				if (!isAstNode(spec) || spec.importKind === 'type') {
					continue;
				}
				const localName = isAstNode(spec.local) && typeof spec.local.name === 'string' ? spec.local.name : null;
				if (localName === null) {
					continue;
				}
				if (spec.type === 'ImportSpecifier') {
					const importedName =
						isAstNode(spec.imported) && typeof spec.imported.name === 'string'
							? spec.imported.name
							: isAstNode(spec.imported) && typeof spec.imported.value === 'string'
								? spec.imported.value
								: localName;
					if (isKelvaCore) {
						if (importedName === 'signal') {
							signalLocalNames.add(localName);
						} else if (importedName === 'store') {
							storeLocalNames.add(localName);
						} else if (importedName === 'computed') {
							computedLocalNames.add(localName);
						}
						if (KELVA_LOWERED_INTRINSICS.has(importedName)) {
							continue;
						}
					}
					imports.push({ kind: 'named', local: localName, imported: importedName, source: resolvedSource });
				} else if (spec.type === 'ImportDefaultSpecifier') {
					imports.push({ kind: 'default', local: localName, imported: 'default', source: resolvedSource });
				} else if (spec.type === 'ImportNamespaceSpecifier') {
					imports.push({ kind: 'namespace', local: localName, imported: '*', source: resolvedSource });
				}
			}
		}
	}

	const components: ComponentSignalMap[] = [];
	function walkFunctions(node: AstNode): void {
		if (node.type === 'ArrowFunctionExpression' || node.type === 'FunctionExpression' || node.type === 'FunctionDeclaration') {
			const sigMap = collectComponentSignals(node, signalLocalNames, storeLocalNames, computedLocalNames);
			if (sigMap !== null && sigMap.slots.length > 0) {
				components.push(sigMap);
			}
		}
		walkAstChildren(node, walkFunctions);
	}

	walkFunctions(program);
	return { imports, components, isMdx };
}

function detectKbpMemberAccess(root: AstNode): boolean {
	let found = false;

	function walk(node: AstNode): void {
		if (found) {
			return;
		}
		if (node.type === 'Identifier' && node.name === '__KELVA__') {
			found = true;
			return;
		}
		if (node.type === 'MemberExpression') {
			const prop = node.property;
			if (node.computed === true) {
				if (isAstNode(prop) && (prop.type === 'Literal' || prop.type === 'StringLiteral') && typeof prop.value === 'string' && KBP_RUNTIME_MEMBERS.has(prop.value)) {
					found = true;
					return;
				}
			} else if (isAstNode(prop) && prop.type === 'Identifier' && typeof prop.name === 'string' && KBP_RUNTIME_MEMBERS.has(prop.name)) {
				found = true;
				return;
			}
		}
		walkAstChildren(node, walk);
	}

	walk(root);
	return found;
}

function collectPatternNames(pattern: AstNode, out: Set<string>): void {
	if (pattern.type === 'Identifier' && typeof pattern.name === 'string') {
		out.add(pattern.name);
		return;
	}
	if (pattern.type === 'AssignmentPattern' && isAstNode(pattern.left)) {
		collectPatternNames(pattern.left, out);
		return;
	}
	if (pattern.type === 'RestElement' && isAstNode(pattern.argument)) {
		collectPatternNames(pattern.argument, out);
		return;
	}
	if (pattern.type === 'ObjectPattern' && Array.isArray(pattern.properties)) {
		for (const prop of pattern.properties) {
			if (!isAstNode(prop)) {
				continue;
			}
			if (prop.type === 'RestElement' && isAstNode(prop.argument)) {
				collectPatternNames(prop.argument, out);
			} else if (isAstNode(prop.value)) {
				collectPatternNames(prop.value, out);
			}
		}
		return;
	}
	if (pattern.type === 'ArrayPattern' && Array.isArray(pattern.elements)) {
		for (const el of pattern.elements) {
			if (isAstNode(el)) {
				collectPatternNames(el, out);
			}
		}
	}
}

function usesThisOrArguments(root: AstNode): boolean {
	let found = false;

	function walk(node: AstNode): void {
		if (found) {
			return;
		}
		if (node.type === 'ThisExpression' || (node.type === 'Identifier' && node.name === 'arguments')) {
			found = true;
			return;
		}
		if (node.type === 'FunctionExpression' || node.type === 'FunctionDeclaration') {
			return;
		}
		walkAstChildren(node, walk);
	}

	walk(root);
	return found;
}

function extractInlinedFunctionInfo(fnNode: AstNode, trimmed: string): InlinedFunctionInfo | null {
	if (fnNode.generator === true) {
		return null;
	}
	if (fnNode.type === 'FunctionExpression' && isAstNode(fnNode.id)) {
		return null;
	}
	const rawParams = Array.isArray(fnNode.params) ? fnNode.params : [];
	const params: string[] = [];
	for (const param of rawParams) {
		if (!isAstNode(param) || param.type !== 'Identifier' || typeof param.name !== 'string') {
			return null;
		}
		params.push(param.name);
	}
	const bodyNode = fnNode.body;
	if (!isAstNode(bodyNode)) {
		return null;
	}
	if (usesThisOrArguments(bodyNode)) {
		return null;
	}

	const isAsync = fnNode.async === true;
	const topLevelDecls = new Set<string>();
	if (bodyNode.type === 'BlockStatement') {
		if (Array.isArray(bodyNode.body)) {
			for (const stmt of bodyNode.body) {
				if (!isAstNode(stmt)) {
					continue;
				}
				if (stmt.type === 'VariableDeclaration' && Array.isArray(stmt.declarations)) {
					for (const decl of stmt.declarations) {
						if (isAstNode(decl) && isAstNode(decl.id)) {
							collectPatternNames(decl.id, topLevelDecls);
						}
					}
				} else if ((stmt.type === 'FunctionDeclaration' || stmt.type === 'ClassDeclaration') && isAstNode(stmt.id) && typeof stmt.id.name === 'string') {
					topLevelDecls.add(stmt.id.name);
				}
			}
		}
		const body = trimmed.slice(bodyNode.start, bodyNode.end - 2).trim();
		return { isAsync, params, body, isExpressionBody: false, topLevelDecls };
	}

	const body = trimmed.slice(bodyNode.start - 1, bodyNode.end - 1).trim();
	return { isAsync, params, body, isExpressionBody: true, topLevelDecls };
}

export function analyzeEntryCode(code: string): EntryCodeInfo {
	const identifiers = new Set<string>();
	const trimmed = code.trim();
	if (trimmed.length === 0) {
		return { isFunctionExpr: false, identifiers, usesKbpMemberAccess: false, inlinedFn: null };
	}

	let program: AstNode;
	try {
		program = parseAst(`(${trimmed})`, { lang: 'tsx', preserveParens: false }, 'entry.tsx') as unknown as AstNode;
	} catch {
		return {
			isFunctionExpr: /^(?:async\s+)?(?:\(|function\b|[A-Za-z_$][A-Za-z0-9_$]*\s*=>)/.test(trimmed),
			identifiers,
			usesKbpMemberAccess: /\b(?:readSignal|writeSignal|readScope|pushFrame|decodeB85|__KELVA__)\b/.test(trimmed),
			inlinedFn: null,
		};
	}

	let isFunctionExpr = false;
	let inlinedFn: InlinedFunctionInfo | null = null;
	if (Array.isArray(program.body) && program.body.length === 1) {
		const stmt = program.body[0];
		if (isAstNode(stmt) && stmt.type === 'ExpressionStatement' && isAstNode(stmt.expression)) {
			const exprType = stmt.expression.type;
			isFunctionExpr = exprType === 'ArrowFunctionExpression' || exprType === 'FunctionExpression';
			if (isFunctionExpr) {
				inlinedFn = extractInlinedFunctionInfo(stmt.expression, trimmed);
			}
		}
	}

	collectAstIdentifiers(program, identifiers);
	const usesKbpMemberAccess = detectKbpMemberAccess(program);
	return { isFunctionExpr, identifiers, usesKbpMemberAccess, inlinedFn };
}

export function resolveSourcePath(sourceFile: string, searchRoots: readonly string[]): string | null {
	if (sourceFile.length === 0) {
		return null;
	}
	if (path.isAbsolute(sourceFile)) {
		return fs.existsSync(sourceFile) ? sourceFile : null;
	}
	for (const rootDir of searchRoots) {
		const candidate = path.resolve(rootDir, sourceFile);
		if (fs.existsSync(candidate)) {
			return candidate;
		}
	}
	return null;
}

export function findEnclosingSignalSlots(sourceInfo: ParsedSourceInfo | null, spanStart: number, spanEnd: number): Map<number, ComponentSignalSlot> {
	const map = new Map<number, ComponentSignalSlot>();
	if (sourceInfo === null || spanEnd <= spanStart) {
		return map;
	}
	let best: ComponentSignalMap | null = null;
	for (const comp of sourceInfo.components) {
		if (comp.start <= spanStart && comp.end >= spanEnd) {
			if (best === null || comp.end - comp.start < best.end - best.start) {
				best = comp;
			}
		}
	}
	const slots = best !== null ? best.slots : sourceInfo.isMdx && sourceInfo.components.length === 1 ? (sourceInfo.components[0]?.slots ?? []) : [];
	for (let i = 0; i < slots.length; i += 1) {
		const slot = slots[i];
		if (slot !== undefined) {
			map.set(i, slot);
		}
	}
	return map;
}
