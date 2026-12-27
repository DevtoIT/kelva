import type { SourceMap } from 'magic-string';
import type { Plugin } from 'vite';

import * as crypto from 'node:crypto';
import MagicString from 'magic-string';
import { parseAst } from 'rolldown/parseAst';

import type { AstNode, ImportSpecifierBinding } from './ast';

import {
	collectHoistedVarNames,
	collectPatternNames,
	collectVarDeclNames,
	detectAstLang,
	forEachValueImport,
	formatImportStatements,
	isAstNode,
	isIntrinsicJsxTag,
	isTypeOnlyAstNode,
	unwrapExpression,
	walkAstChildren,
} from './ast';
import { DEFAULT_EXCLUDE, matchesPattern, stripIdQuery } from './utils';

export const DEFAULT_LAZY_THRESHOLD_BYTES = 1024;
export const DEFAULT_VIRTUAL_LAZY_PREFIX = 'virtual:kelva/lazy/';

export interface KelvaClientLazyOptions {
	readonly include?: RegExp | readonly RegExp[];
	readonly exclude?: RegExp | readonly RegExp[];
	readonly thresholdBytes?: number;
	readonly virtualPrefix?: string;
}

export interface VirtualLazyChunk {
	readonly hash: string;
	readonly id: string;
	readonly resolvedId: string;
	readonly code: string;
	readonly importer: string;
}

export interface KelvaClientLazyTransformResult {
	readonly code: string;
	readonly map: SourceMap;
	readonly chunks: readonly VirtualLazyChunk[];
	readonly moduleType?: 'tsx';
}

interface ImportBindingInfo extends ImportSpecifierBinding {
	readonly stmt: AstNode;
	readonly spec: AstNode;
	readonly isExternal: boolean;
}

type ScopeBindingKind = 'import' | 'const' | 'mutable';

interface LexicalScope {
	readonly parent: LexicalScope | null;
	readonly node: AstNode;
	readonly bindings: Map<string, ScopeBindingKind>;
}

interface IdentifierRef {
	readonly name: string;
	readonly pos: number;
	readonly resolvedScope: LexicalScope | null;
	readonly resolvedKind: ScopeBindingKind | null;
}

interface LazyCandidate {
	readonly callNode: AstNode;
	readonly calleeEnd: number;
	readonly calleeStart: number;
	readonly fnNode: AstNode;
	readonly optsNode: AstNode | null;
	readonly bodyBytes: number;
	readonly capturedImports: readonly ImportBindingInfo[];
	readonly capturedLocals: readonly string[];
}

const DEFAULT_INCLUDE = /\.(?:[jt]sx?|mdx)$/;

function isKelvaCoreSource(source: string): boolean {
	return source === '@kelva/core' || source.startsWith('@kelva/core/');
}

function getJsxMemberRoot(node: AstNode): AstNode | null {
	let cur: AstNode = node;
	while (cur.type === 'JSXMemberExpression' && isAstNode(cur.object)) {
		cur = cur.object;
	}
	return cur.type === 'JSXIdentifier' ? cur : null;
}

function collectReassignedIdentifiers(program: AstNode): Set<string> {
	const reassigned = new Set<string>();

	function markTarget(target: AstNode): void {
		const node = unwrapExpression(target);
		if (node.type === 'Identifier' && typeof node.name === 'string') {
			reassigned.add(node.name);
			return;
		}
		if (node.type === 'ArrayPattern' || node.type === 'ObjectPattern' || node.type === 'RestElement' || node.type === 'AssignmentPattern') {
			collectPatternNames(node, reassigned);
		}
	}

	function walk(node: AstNode): void {
		if (isTypeOnlyAstNode(node)) {
			return;
		}
		if (node.type === 'AssignmentExpression' && isAstNode(node.left)) {
			markTarget(node.left);
		} else if (node.type === 'UpdateExpression' && isAstNode(node.argument)) {
			markTarget(node.argument);
		} else if ((node.type === 'ForInStatement' || node.type === 'ForOfStatement') && isAstNode(node.left) && node.left.type !== 'VariableDeclaration') {
			markTarget(node.left);
		}
		walkAstChildren(node, walk);
	}

	walk(program);
	return reassigned;
}

function collectHoistedVars(root: AstNode, out: Map<string, ScopeBindingKind>): void {
	const names = new Set<string>();
	collectHoistedVarNames(root, names);
	for (const name of names) {
		out.set(name, 'mutable');
	}
}

function collectBlockDeclarations(statements: unknown, reassigned: ReadonlySet<string>, out: Map<string, ScopeBindingKind>, includeVar: boolean): void {
	if (!Array.isArray(statements)) {
		return;
	}
	for (const item of statements) {
		if (!isAstNode(item)) {
			continue;
		}
		const stmt = (item.type === 'ExportNamedDeclaration' || item.type === 'ExportDefaultDeclaration') && isAstNode(item.declaration) ? item.declaration : item;
		if (stmt.type === 'VariableDeclaration') {
			if (stmt.kind === 'var' && !includeVar) {
				continue;
			}
			const isConst = stmt.kind === 'const';
			const names = new Set<string>();
			collectVarDeclNames(stmt, names);
			for (const name of names) {
				out.set(name, isConst && !reassigned.has(name) ? 'const' : 'mutable');
			}
		} else if (
			(stmt.type === 'FunctionDeclaration' || stmt.type === 'ClassDeclaration' || stmt.type === 'TSEnumDeclaration') &&
			isAstNode(stmt.id) &&
			typeof stmt.id.name === 'string'
		) {
			const name = stmt.id.name;
			out.set(name, reassigned.has(name) ? 'mutable' : 'const');
		}
	}
}

function usesDisallowedFnFeature(fnNode: AstNode): boolean {
	let disallowed = false;

	function walk(node: AstNode, isRootFn: boolean, inNestedFn: boolean): void {
		if (disallowed || isTypeOnlyAstNode(node)) {
			return;
		}
		const nextInNestedFn = inNestedFn || (!isRootFn && (node.type === 'FunctionDeclaration' || node.type === 'FunctionExpression'));
		if (node.type === 'MetaProperty') {
			disallowed = true;
			return;
		}
		if (!nextInNestedFn && (node.type === 'ThisExpression' || node.type === 'Super')) {
			disallowed = true;
			return;
		}
		if (node.type === 'Identifier' && (node.name === 'eval' || (!nextInNestedFn && node.name === 'arguments'))) {
			disallowed = true;
			return;
		}
		walkAstChildren(node, (child) => walk(child, false, nextInNestedFn));
	}

	walk(fnNode, true, false);
	return disallowed;
}

function resolveBinding(scope: LexicalScope | null, name: string): { readonly scope: LexicalScope; readonly kind: ScopeBindingKind } | null {
	let cur = scope;
	while (cur !== null) {
		const kind = cur.bindings.get(name);
		if (kind !== undefined) {
			return { scope: cur, kind };
		}
		cur = cur.parent;
	}
	return null;
}

function isScopeInside(inner: LexicalScope, outerNode: AstNode): boolean {
	let cur: LexicalScope | null = inner;
	while (cur !== null) {
		if (cur.node === outerNode) {
			return true;
		}
		cur = cur.parent;
	}
	return false;
}

function advancePastNewline(code: string, pos: number): number {
	if (code[pos] === '\r' && code[pos + 1] === '\n') {
		return pos + 2;
	}
	return code[pos] === '\n' ? pos + 1 : pos;
}

function rewriteImportStatement(stmt: AstNode, code: string, removeLocals: ReadonlySet<string>): string | null {
	if (!Array.isArray(stmt.specifiers) || stmt.specifiers.length === 0) {
		return code.slice(stmt.start, stmt.end);
	}
	const rawSource = isAstNode(stmt.source) ? code.slice(stmt.source.start, stmt.source.end) : null;
	if (rawSource === null) {
		return code.slice(stmt.start, stmt.end);
	}

	let defaultLocal: string | null = null;
	let namespaceLocal: string | null = null;
	const namedSpecs: string[] = [];

	for (const spec of stmt.specifiers) {
		if (!isAstNode(spec)) {
			continue;
		}
		if (spec.importKind === 'type') {
			namedSpecs.push(code.slice(spec.start, spec.end));
			continue;
		}
		const local = isAstNode(spec.local) && typeof spec.local.name === 'string' ? spec.local.name : null;
		if (local === null || removeLocals.has(local)) {
			continue;
		}
		if (spec.type === 'ImportDefaultSpecifier') {
			defaultLocal = local;
		} else if (spec.type === 'ImportNamespaceSpecifier') {
			namespaceLocal = local;
		} else if (spec.type === 'ImportSpecifier') {
			namedSpecs.push(code.slice(spec.start, spec.end));
		}
	}

	if (defaultLocal === null && namespaceLocal === null && namedSpecs.length === 0) {
		return null;
	}

	if (namespaceLocal !== null && defaultLocal !== null && namedSpecs.length === 0) {
		return `import ${defaultLocal}, * as ${namespaceLocal} from ${rawSource};`;
	}
	if (namespaceLocal !== null && defaultLocal === null && namedSpecs.length === 0) {
		return `import * as ${namespaceLocal} from ${rawSource};`;
	}
	const clauses: string[] = [];
	if (defaultLocal !== null) {
		clauses.push(defaultLocal);
	}
	if (namedSpecs.length > 0) {
		clauses.push(`{ ${namedSpecs.join(', ')} }`);
	}
	return `import ${clauses.join(', ')} from ${rawSource};`;
}

function chooseUniqueIdent(base: string, allNames: ReadonlySet<string>): string {
	if (!allNames.has(base)) {
		return base;
	}
	let idx = 1;
	while (allNames.has(`${base}_${idx}`)) {
		idx += 1;
	}
	return `${base}_${idx}`;
}

export function transformKelvaClientLazy(
	code: string,
	id = 'file.tsx',
	options?: { readonly thresholdBytes?: number; readonly virtualPrefix?: string },
): KelvaClientLazyTransformResult | null {
	if (!code.includes('lazy$') && !code.includes('@kelva/core')) {
		return null;
	}

	const cleanId = stripIdQuery(id);
	const ext = detectAstLang(cleanId);
	const thresholdBytes = options?.thresholdBytes ?? DEFAULT_LAZY_THRESHOLD_BYTES;
	const virtualPrefix = options?.virtualPrefix ?? DEFAULT_VIRTUAL_LAZY_PREFIX;

	let program: AstNode;
	try {
		program = parseAst(code, { lang: ext, preserveParens: true }, cleanId) as unknown as AstNode;
	} catch {
		return null;
	}

	if (!Array.isArray(program.body)) {
		return null;
	}

	const importBindings = new Map<string, ImportBindingInfo>();
	const importStmts: AstNode[] = [];
	const lazyLocalNames = new Set<string>();
	const kelvaNamespaces = new Set<string>();
	let lastImportEnd = 0;

	for (const stmt of program.body) {
		if (!isAstNode(stmt) || stmt.type !== 'ImportDeclaration') {
			continue;
		}
		if (stmt.end > lastImportEnd) {
			lastImportEnd = stmt.end;
		}
		if (stmt.importKind === 'type' || !Array.isArray(stmt.specifiers) || !isAstNode(stmt.source) || typeof stmt.source.value !== 'string') {
			continue;
		}
		importStmts.push(stmt);
		const isCore = stmt.source.value === '@kelva/core';
		const isExternal = !isKelvaCoreSource(stmt.source.value);
		forEachValueImport(stmt, (binding, spec) => {
			if (isCore && binding.kind === 'named' && binding.imported === 'lazy$') {
				lazyLocalNames.add(binding.local);
			} else if (isCore && binding.kind === 'namespace') {
				kelvaNamespaces.add(binding.local);
			}
			importBindings.set(binding.local, { ...binding, stmt, spec, isExternal });
		});
	}

	if (lazyLocalNames.size === 0 && kelvaNamespaces.size === 0) {
		return null;
	}

	const reassigned = collectReassignedIdentifiers(program);
	const moduleBindings = new Map<string, ScopeBindingKind>();
	for (const local of importBindings.keys()) {
		moduleBindings.set(local, reassigned.has(local) ? 'mutable' : 'import');
	}
	collectHoistedVars(program, moduleBindings);
	collectBlockDeclarations(program.body, reassigned, moduleBindings, true);

	const moduleScope: LexicalScope = { parent: null, node: program, bindings: moduleBindings };
	const allIdentifierNames = new Set<string>(moduleBindings.keys());
	const allRefs: IdentifierRef[] = [];
	const rawLazyCalls: Array<{ readonly callNode: AstNode; readonly calleeStart: number; readonly calleeEnd: number; readonly fnNode: AstNode; readonly optsNode: AstNode | null }> =
		[];

	function recordRef(name: string, pos: number, scope: LexicalScope): void {
		allIdentifierNames.add(name);
		const resolved = resolveBinding(scope, name);
		allRefs.push({ name, pos, resolvedScope: resolved?.scope ?? null, resolvedKind: resolved?.kind ?? null });
	}

	function isLazyCallee(calleeRaw: AstNode, scope: LexicalScope): boolean {
		const callee = unwrapExpression(calleeRaw);
		if (callee.type === 'Identifier' && typeof callee.name === 'string' && lazyLocalNames.has(callee.name)) {
			const resolved = resolveBinding(scope, callee.name);
			return resolved?.scope === moduleScope && resolved.kind === 'import';
		}
		if (
			callee.type === 'MemberExpression' &&
			callee.computed !== true &&
			isAstNode(callee.object) &&
			callee.object.type === 'Identifier' &&
			typeof callee.object.name === 'string' &&
			kelvaNamespaces.has(callee.object.name) &&
			isAstNode(callee.property) &&
			callee.property.type === 'Identifier' &&
			callee.property.name === 'lazy$'
		) {
			const resolved = resolveBinding(scope, callee.object.name);
			return resolved?.scope === moduleScope && resolved.kind === 'import';
		}
		return false;
	}

	function walkPatternReferences(pattern: AstNode, scope: LexicalScope, insideLazyCall: boolean): void {
		if (isTypeOnlyAstNode(pattern)) {
			return;
		}
		if (pattern.type === 'AssignmentPattern') {
			if (isAstNode(pattern.left)) {
				walkPatternReferences(pattern.left, scope, insideLazyCall);
			}
			if (isAstNode(pattern.right)) {
				walkNode(pattern.right, scope, insideLazyCall);
			}
			return;
		}
		if (pattern.type === 'RestElement' && isAstNode(pattern.argument)) {
			walkPatternReferences(pattern.argument, scope, insideLazyCall);
			return;
		}
		if (pattern.type === 'ObjectPattern' && Array.isArray(pattern.properties)) {
			for (const prop of pattern.properties) {
				if (!isAstNode(prop)) {
					continue;
				}
				if (prop.type === 'RestElement' && isAstNode(prop.argument)) {
					walkPatternReferences(prop.argument, scope, insideLazyCall);
				} else {
					if (prop.computed === true && isAstNode(prop.key)) {
						walkNode(prop.key, scope, insideLazyCall);
					}
					if (isAstNode(prop.value)) {
						walkPatternReferences(prop.value, scope, insideLazyCall);
					}
				}
			}
			return;
		}
		if (pattern.type === 'ArrayPattern' && Array.isArray(pattern.elements)) {
			for (const el of pattern.elements) {
				if (isAstNode(el)) {
					walkPatternReferences(el, scope, insideLazyCall);
				}
			}
		}
	}

	function walkNode(node: AstNode, scope: LexicalScope, insideLazyCall: boolean): void {
		if (isTypeOnlyAstNode(node) || node.type === 'ImportDeclaration') {
			return;
		}

		if (node.type === 'Identifier' && typeof node.name === 'string') {
			recordRef(node.name, node.start, scope);
			return;
		}

		if (node.type === 'FunctionDeclaration' || node.type === 'FunctionExpression' || node.type === 'ArrowFunctionExpression') {
			const fnBindings = new Map<string, ScopeBindingKind>();
			if (node.type === 'FunctionExpression' && isAstNode(node.id) && typeof node.id.name === 'string') {
				allIdentifierNames.add(node.id.name);
				fnBindings.set(node.id.name, reassigned.has(node.id.name) ? 'mutable' : 'const');
			}
			if (Array.isArray(node.params)) {
				const paramNames = new Set<string>();
				for (const param of node.params) {
					if (isAstNode(param)) {
						collectPatternNames(param, paramNames);
					}
				}
				for (const pName of paramNames) {
					allIdentifierNames.add(pName);
					fnBindings.set(pName, reassigned.has(pName) ? 'mutable' : 'const');
				}
			}
			if (isAstNode(node.body)) {
				collectHoistedVars(node.body, fnBindings);
				if (node.body.type === 'BlockStatement') {
					collectBlockDeclarations(node.body.body, reassigned, fnBindings, true);
				}
			}
			for (const name of fnBindings.keys()) {
				allIdentifierNames.add(name);
			}
			const fnScope: LexicalScope = { parent: scope, node, bindings: fnBindings };
			if (Array.isArray(node.params)) {
				for (const param of node.params) {
					if (isAstNode(param)) {
						walkPatternReferences(param, fnScope, insideLazyCall);
					}
				}
			}
			if (isAstNode(node.body)) {
				if (node.body.type === 'BlockStatement' && Array.isArray(node.body.body)) {
					for (const stmt of node.body.body) {
						if (isAstNode(stmt)) {
							walkNode(stmt, fnScope, insideLazyCall);
						}
					}
				} else {
					walkNode(node.body, fnScope, insideLazyCall);
				}
			}
			return;
		}

		if (node.type === 'BlockStatement' || node.type === 'SwitchStatement') {
			const stmts = node.type === 'BlockStatement' ? node.body : node.cases;
			const blockBindings = new Map<string, ScopeBindingKind>();
			if (node.type === 'BlockStatement') {
				collectBlockDeclarations(stmts, reassigned, blockBindings, false);
			} else if (Array.isArray(node.cases)) {
				for (const c of node.cases) {
					if (isAstNode(c)) {
						collectBlockDeclarations(c.consequent, reassigned, blockBindings, false);
					}
				}
			}
			for (const name of blockBindings.keys()) {
				allIdentifierNames.add(name);
			}
			const blockScope: LexicalScope = blockBindings.size > 0 ? { parent: scope, node, bindings: blockBindings } : scope;
			if (node.type === 'SwitchStatement' && isAstNode(node.discriminant)) {
				walkNode(node.discriminant, scope, insideLazyCall);
			}
			if (Array.isArray(stmts)) {
				for (const item of stmts) {
					if (isAstNode(item)) {
						walkNode(item, blockScope, insideLazyCall);
					}
				}
			}
			return;
		}

		if (node.type === 'ForStatement' || node.type === 'ForInStatement' || node.type === 'ForOfStatement') {
			const loopBindings = new Map<string, ScopeBindingKind>();
			const header = isAstNode(node.init) ? node.init : isAstNode(node.left) ? node.left : null;
			if (header !== null && header.type === 'VariableDeclaration') {
				collectBlockDeclarations([header], reassigned, loopBindings, false);
			}
			for (const name of loopBindings.keys()) {
				allIdentifierNames.add(name);
			}
			const loopScope: LexicalScope = loopBindings.size > 0 ? { parent: scope, node, bindings: loopBindings } : scope;
			walkAstChildren(node, (child) => walkNode(child, loopScope, insideLazyCall));
			return;
		}

		if (node.type === 'CatchClause') {
			const catchBindings = new Map<string, ScopeBindingKind>();
			if (isAstNode(node.param)) {
				const names = new Set<string>();
				collectPatternNames(node.param, names);
				for (const name of names) {
					allIdentifierNames.add(name);
					catchBindings.set(name, reassigned.has(name) ? 'mutable' : 'const');
				}
			}
			const catchScope: LexicalScope = catchBindings.size > 0 ? { parent: scope, node, bindings: catchBindings } : scope;
			if (isAstNode(node.param)) {
				walkPatternReferences(node.param, catchScope, insideLazyCall);
			}
			if (isAstNode(node.body)) {
				walkNode(node.body, catchScope, insideLazyCall);
			}
			return;
		}

		if (node.type === 'VariableDeclaration' && Array.isArray(node.declarations)) {
			for (const decl of node.declarations) {
				if (!isAstNode(decl)) {
					continue;
				}
				if (isAstNode(decl.id)) {
					walkPatternReferences(decl.id, scope, insideLazyCall);
				}
				if (isAstNode(decl.init)) {
					walkNode(decl.init, scope, insideLazyCall);
				}
			}
			return;
		}

		if (node.type === 'ClassDeclaration' || node.type === 'ClassExpression') {
			const classBindings = new Map<string, ScopeBindingKind>();
			if (node.type === 'ClassExpression' && isAstNode(node.id) && typeof node.id.name === 'string') {
				allIdentifierNames.add(node.id.name);
				classBindings.set(node.id.name, 'const');
			}
			const classScope: LexicalScope = classBindings.size > 0 ? { parent: scope, node, bindings: classBindings } : scope;
			if (isAstNode(node.superClass)) {
				walkNode(node.superClass, scope, insideLazyCall);
			}
			if (isAstNode(node.body)) {
				walkNode(node.body, classScope, insideLazyCall);
			}
			return;
		}

		if (node.type === 'MemberExpression') {
			if (isAstNode(node.object)) {
				walkNode(node.object, scope, insideLazyCall);
			}
			if (node.computed === true && isAstNode(node.property)) {
				walkNode(node.property, scope, insideLazyCall);
			}
			return;
		}

		if (node.type === 'Property' || node.type === 'ObjectProperty' || node.type === 'MethodDefinition' || node.type === 'PropertyDefinition') {
			if (node.computed === true && isAstNode(node.key)) {
				walkNode(node.key, scope, insideLazyCall);
			}
			if (isAstNode(node.value)) {
				walkNode(node.value, scope, insideLazyCall);
			}
			return;
		}

		if (node.type === 'LabeledStatement' || node.type === 'BreakStatement' || node.type === 'ContinueStatement') {
			if (node.type === 'LabeledStatement' && isAstNode(node.body)) {
				walkNode(node.body, scope, insideLazyCall);
			}
			return;
		}

		if (node.type === 'ExportSpecifier') {
			if (isAstNode(node.local) && node.local.type === 'Identifier' && typeof node.local.name === 'string') {
				recordRef(node.local.name, node.local.start, scope);
			}
			return;
		}

		if (node.type === 'JSXOpeningElement') {
			if (isAstNode(node.name)) {
				if (node.name.type === 'JSXIdentifier' && typeof node.name.name === 'string' && !isIntrinsicJsxTag(node.name.name)) {
					recordRef(node.name.name, node.name.start, scope);
				} else if (node.name.type === 'JSXMemberExpression') {
					const root = getJsxMemberRoot(node.name);
					if (root !== null && typeof root.name === 'string') {
						recordRef(root.name, root.start, scope);
					}
				}
			}
			if (Array.isArray(node.attributes)) {
				for (const attr of node.attributes) {
					if (isAstNode(attr)) {
						walkNode(attr, scope, insideLazyCall);
					}
				}
			}
			return;
		}

		if (node.type === 'JSXClosingElement') {
			return;
		}

		if (node.type === 'JSXAttribute') {
			if (isAstNode(node.value)) {
				walkNode(node.value, scope, insideLazyCall);
			}
			return;
		}

		if (node.type === 'CallExpression' && isAstNode(node.callee) && Array.isArray(node.arguments)) {
			let nextInsideLazy = insideLazyCall;
			if (!insideLazyCall && isLazyCallee(node.callee, scope) && node.arguments.length >= 1 && node.arguments.length <= 2) {
				const rawFirst = node.arguments[0];
				const rawSecond = node.arguments[1];
				const firstUnwrapped = isAstNode(rawFirst) && rawFirst.type !== 'SpreadElement' ? unwrapExpression(rawFirst) : null;
				const secondOk = rawSecond === undefined || (isAstNode(rawSecond) && rawSecond.type !== 'SpreadElement');
				if (
					firstUnwrapped !== null &&
					secondOk &&
					(firstUnwrapped.type === 'ArrowFunctionExpression' || firstUnwrapped.type === 'FunctionExpression') &&
					firstUnwrapped.generator !== true &&
					isAstNode(firstUnwrapped.body) &&
					!usesDisallowedFnFeature(firstUnwrapped)
				) {
					rawLazyCalls.push({
						callNode: node,
						calleeStart: node.callee.start,
						calleeEnd: node.callee.end,
						fnNode: firstUnwrapped,
						optsNode: isAstNode(rawSecond) ? rawSecond : null,
					});
					nextInsideLazy = true;
				}
			}
			walkNode(node.callee, scope, nextInsideLazy);
			for (const arg of node.arguments) {
				if (isAstNode(arg)) {
					walkNode(arg, scope, nextInsideLazy);
				}
			}
			return;
		}

		walkAstChildren(node, (child) => walkNode(child, scope, insideLazyCall));
	}

	for (const stmt of program.body) {
		if (isAstNode(stmt) && stmt.type !== 'ImportDeclaration') {
			walkNode(stmt, moduleScope, false);
		}
	}

	if (rawLazyCalls.length === 0) {
		return null;
	}

	const candidates: LazyCandidate[] = [];
	for (const raw of rawLazyCalls) {
		const fnStart = raw.fnNode.start;
		const fnEnd = raw.fnNode.end;
		const capturedImportsMap = new Map<string, ImportBindingInfo>();
		const capturedLocalsSet = new Set<string>();
		let touchesMutableOuter = false;

		for (const ref of allRefs) {
			if (ref.pos < fnStart || ref.pos >= fnEnd) {
				continue;
			}
			if (ref.resolvedScope === null) {
				continue;
			}
			if (isScopeInside(ref.resolvedScope, raw.fnNode)) {
				continue;
			}
			if (ref.resolvedKind === 'mutable') {
				touchesMutableOuter = true;
				break;
			}
			if (ref.resolvedKind === 'import' && ref.resolvedScope === moduleScope) {
				const imp = importBindings.get(ref.name);
				if (imp !== undefined) {
					capturedImportsMap.set(imp.local, imp);
				}
			} else if (ref.resolvedKind === 'const') {
				capturedLocalsSet.add(ref.name);
			}
		}

		if (touchesMutableOuter) {
			continue;
		}

		const bodyNode = raw.fnNode.body as AstNode;
		const bodyBytes = Buffer.byteLength(code.slice(bodyNode.start, bodyNode.end), 'utf8');
		candidates.push({
			callNode: raw.callNode,
			calleeStart: raw.calleeStart,
			calleeEnd: raw.calleeEnd,
			fnNode: raw.fnNode,
			optsNode: raw.optsNode,
			bodyBytes,
			capturedImports: Array.from(capturedImportsMap.values()),
			capturedLocals: Array.from(capturedLocalsSet),
		});
	}

	if (candidates.length === 0) {
		return null;
	}

	const collectImportsUsedOutside = (group: readonly LazyCandidate[]): Set<string> => {
		const used = new Set<string>();
		for (const ref of allRefs) {
			if (ref.resolvedScope === moduleScope && ref.resolvedKind === 'import' && !group.some((c) => ref.pos >= c.fnNode.start && ref.pos < c.fnNode.end)) {
				used.add(ref.name);
			}
		}
		return used;
	};

	const importsUsedOutsideCandidates = collectImportsUsedOutside(candidates);

	let selected = [...candidates];
	while (true) {
		const usedOutsideSelected = new Set<string>(importsUsedOutsideCandidates);
		for (const cand of candidates) {
			if (!selected.includes(cand)) {
				for (const imp of cand.capturedImports) {
					usedOutsideSelected.add(imp.local);
				}
			}
		}
		const nextSelected = selected.filter((cand) => cand.bodyBytes >= thresholdBytes || cand.capturedImports.some((imp) => imp.isExternal && !usedOutsideSelected.has(imp.local)));
		if (nextSelected.length === selected.length) {
			break;
		}
		selected = nextSelected;
	}

	if (selected.length === 0) {
		return null;
	}

	const remainingUsedImports = collectImportsUsedOutside(selected);

	const s = new MagicString(code);
	const chunks: VirtualLazyChunk[] = [];
	const cacheVarDecls: string[] = [];
	const argsParam = chooseUniqueIdent('__a', allIdentifierNames);
	allIdentifierNames.add(argsParam);
	const modParam = chooseUniqueIdent('__m', allIdentifierNames);
	allIdentifierNames.add(modParam);
	const errParam = chooseUniqueIdent('__e', allIdentifierNames);
	allIdentifierNames.add(errParam);

	for (let idx = 0; idx < selected.length; idx += 1) {
		const cand = selected[idx];
		if (cand === undefined) {
			continue;
		}
		const cacheVar = chooseUniqueIdent(`__kv_lazy_${idx}`, allIdentifierNames);
		allIdentifierNames.add(cacheVar);
		cacheVarDecls.push(`let ${cacheVar};`);

		const fnSlice = code.slice(cand.fnNode.start, cand.fnNode.end);
		const importLines = formatImportStatements(cand.capturedImports);
		const exportLine = cand.capturedLocals.length > 0 ? `export const __lazy = ([${cand.capturedLocals.join(', ')}]) => (${fnSlice});` : `export const __lazy = (${fnSlice});`;
		const virtualCode = importLines.length > 0 ? `${importLines.join('\n')}\n\n${exportLine}\n` : `${exportLine}\n`;

		const hash = crypto.createHash('sha256').update(cleanId).update('\0').update(String(idx)).update('\0').update(virtualCode).digest('hex').slice(0, 12);
		const virtualId = `${virtualPrefix}${hash}`;
		const resolvedId = `\0${virtualId}.${ext}`;

		chunks.push({ hash, id: virtualId, resolvedId, code: virtualCode, importer: cleanId });

		const calleeCode = code.slice(cand.calleeStart, cand.calleeEnd);
		const invokeExpr = cand.capturedLocals.length > 0 ? `${modParam}.__lazy([${cand.capturedLocals.join(', ')}])(...${argsParam})` : `${modParam}.__lazy(...${argsParam})`;
		const optsSuffix = cand.optsNode !== null ? `, ${code.slice(cand.optsNode.start, cand.optsNode.end)}` : '';
		const replacement = `${calleeCode}((...${argsParam}) => (${cacheVar} ??= import(${JSON.stringify(virtualId)}).catch((${errParam}) => { ${cacheVar} = undefined; throw ${errParam}; })).then((${modParam}) => ${invokeExpr})${optsSuffix})`;
		s.overwrite(cand.callNode.start, cand.callNode.end, replacement);
	}

	const removedImports = new Set<string>();
	for (const cand of selected) {
		for (const imp of cand.capturedImports) {
			if (!remainingUsedImports.has(imp.local)) {
				removedImports.add(imp.local);
			}
		}
	}

	if (removedImports.size > 0) {
		for (const stmt of importStmts) {
			if (!Array.isArray(stmt.specifiers) || stmt.specifiers.length === 0) {
				continue;
			}
			const hasRemovedValueSpec = stmt.specifiers.some((spec) => {
				if (!isAstNode(spec) || spec.importKind === 'type') {
					return false;
				}
				const local = isAstNode(spec.local) && typeof spec.local.name === 'string' ? spec.local.name : null;
				return local !== null && removedImports.has(local);
			});
			if (!hasRemovedValueSpec) {
				continue;
			}
			const rewritten = rewriteImportStatement(stmt, code, removedImports);
			if (rewritten === null) {
				s.remove(stmt.start, advancePastNewline(code, stmt.end));
			} else {
				s.overwrite(stmt.start, stmt.end, rewritten);
			}
		}
	}

	if (cacheVarDecls.length > 0) {
		const declBlock = `${cacheVarDecls.join(' ')}\n`;
		if (lastImportEnd > 0) {
			s.appendLeft(advancePastNewline(code, lastImportEnd), declBlock);
		} else {
			s.prepend(declBlock);
		}
	}

	const map = s.generateMap({ hires: true, source: cleanId });
	if (cleanId.endsWith('.mdx')) {
		return { code: s.toString(), map, chunks, moduleType: 'tsx' };
	}
	return { code: s.toString(), map, chunks };
}

export function kelvaClientLazy(options: KelvaClientLazyOptions = {}): Plugin {
	const include = options.include ?? DEFAULT_INCLUDE;
	const exclude = options.exclude ?? DEFAULT_EXCLUDE;
	const thresholdBytes = options.thresholdBytes ?? DEFAULT_LAZY_THRESHOLD_BYTES;
	const virtualPrefix = options.virtualPrefix ?? DEFAULT_VIRTUAL_LAZY_PREFIX;
	const resolvedPrefix = `\0${virtualPrefix}`;

	const chunksByVirtualId = new Map<string, VirtualLazyChunk>();
	const chunksByResolvedId = new Map<string, VirtualLazyChunk>();
	const virtualIdsByImporter = new Map<string, string[]>();

	const evictVirtualIds = (ids: readonly string[] | undefined, keep?: ReadonlySet<string>): void => {
		if (ids === undefined) {
			return;
		}
		for (const id of ids) {
			if (keep?.has(id)) {
				continue;
			}
			const old = chunksByVirtualId.get(id);
			chunksByVirtualId.delete(id);
			if (old !== undefined) {
				chunksByResolvedId.delete(old.resolvedId);
			}
		}
	};

	return {
		name: 'kelva-client-lazy',
		enforce: 'pre',
		transform(code, id) {
			if (id.startsWith('\0')) {
				return null;
			}
			const cleanId = stripIdQuery(id);
			if (!matchesPattern(cleanId, include) || matchesPattern(cleanId, exclude)) {
				return null;
			}
			const result = transformKelvaClientLazy(code, cleanId, { thresholdBytes, virtualPrefix });
			if (result === null) {
				evictVirtualIds(virtualIdsByImporter.get(cleanId));
				virtualIdsByImporter.delete(cleanId);
				return null;
			}

			const nextIds = result.chunks.map((c) => c.id);
			evictVirtualIds(virtualIdsByImporter.get(cleanId), new Set(nextIds));
			virtualIdsByImporter.set(cleanId, nextIds);

			for (const chunk of result.chunks) {
				chunksByVirtualId.set(chunk.id, chunk);
				chunksByResolvedId.set(chunk.resolvedId, chunk);
			}

			if (result.moduleType !== undefined) {
				return { code: result.code, map: result.map, moduleType: result.moduleType };
			}
			return { code: result.code, map: result.map };
		},
		resolveId(source, importer) {
			if (source.startsWith(virtualPrefix)) {
				const chunk = chunksByVirtualId.get(stripIdQuery(source));
				if (chunk !== undefined) {
					return chunk.resolvedId;
				}
			}
			if (importer?.startsWith(resolvedPrefix) && !source.startsWith('\0') && !source.startsWith('virtual:')) {
				const owner = chunksByResolvedId.get(stripIdQuery(importer));
				if (owner !== undefined && typeof this.resolve === 'function') {
					return this.resolve(source, owner.importer, { skipSelf: true });
				}
			}
			return null;
		},
		load(id) {
			if (!id.startsWith(resolvedPrefix)) {
				return null;
			}
			const chunk = chunksByResolvedId.get(stripIdQuery(id));
			return chunk?.code ?? null;
		},
	};
}
