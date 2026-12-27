import type { SourceMap } from 'magic-string';
import type { Plugin } from 'vite';

import MagicString from 'magic-string';
import { parseAst } from 'rolldown/parseAst';

import type { AstNode } from './ast';

import { collectHoistedVarNames, collectPatternNames, collectVarDeclNames, isAstNode, isIntrinsicJsxTag, isTypeOnlyAstNode, unwrapExpression, walkAstChildren } from './ast';
import { DEFAULT_EXCLUDE, matchesPattern, stripIdQuery } from './utils';

export interface KelvaJsxOptions {
	readonly include?: RegExp | readonly RegExp[];
	readonly exclude?: RegExp | readonly RegExp[];
	readonly allowVirtualPrefixes?: readonly string[];
}

export interface KelvaJsxTransformResult {
	readonly code: string;
	readonly map: SourceMap;
	readonly moduleType?: 'tsx';
}

interface ExpressionAnalysis {
	hasDynamicRead: boolean;
	hasDisallowedControl: boolean;
}

interface WrapEdit {
	readonly start: number;
	readonly end: number;
	readonly wrapParens: boolean;
}

interface StaticModuleBindings {
	readonly imports: ReadonlyMap<string, { readonly isDataAsset: boolean }>;
	readonly consts: ReadonlySet<string>;
}

const DEFAULT_INCLUDE = /\.(?:[jt]sx|mdx)$/;
export const DEFAULT_VIRTUAL_PREFIXES: readonly string[] = ['\0virtual:kelva/chunk/', '\0virtual:kelva/lazy/', '\0kelva:split:'];
const DATA_ASSET_IMPORT_RE = /\.(?:css|scss|sass|less|styl|stylus|pcss|postcss|json)$/;
const EVENT_PROP_RE = /^on[A-Z][A-Za-z0-9]*\$(?:(?:prevent|stop|self)(?:\$(?:prevent|stop|self))*)?$/;

function isEventPropName(name: string): boolean {
	return EVENT_PROP_RE.test(name);
}

function isSkippedAttrName(name: string): boolean {
	return name === 'key' || name === 'ref' || name === 'children' || isEventPropName(name);
}

function isIntrinsicOpeningName(nameNode: AstNode | undefined): boolean {
	if (nameNode === undefined) {
		return false;
	}
	if (nameNode.type === 'JSXNamespacedName') {
		return true;
	}
	return nameNode.type === 'JSXIdentifier' && typeof nameNode.name === 'string' && nameNode.name.length > 0 && isIntrinsicJsxTag(nameNode.name);
}

function getJsxAttrName(attrNode: AstNode): string | null {
	const nameNode = attrNode.name;
	if (!isAstNode(nameNode)) {
		return null;
	}
	if (nameNode.type === 'JSXIdentifier' && typeof nameNode.name === 'string') {
		return nameNode.name;
	}
	if (nameNode.type === 'JSXNamespacedName' && isAstNode(nameNode.namespace) && isAstNode(nameNode.name)) {
		return `${String(nameNode.namespace.name)}:${String(nameNode.name.name)}`;
	}
	return null;
}

function collectMutationRootNames(target: AstNode, out: Set<string>): void {
	const node = unwrapExpression(target);
	if (node.type === 'Identifier' && typeof node.name === 'string') {
		out.add(node.name);
		return;
	}
	if (node.type === 'MemberExpression' && isAstNode(node.object)) {
		collectMutationRootNames(node.object, out);
		return;
	}
	if (node.type === 'ChainExpression' && isAstNode(node.expression)) {
		collectMutationRootNames(node.expression, out);
		return;
	}
	if (node.type === 'ArrayPattern' || node.type === 'ObjectPattern' || node.type === 'RestElement' || node.type === 'AssignmentPattern') {
		collectPatternNames(node, out);
	}
}

function collectMutatedIdentifiers(program: AstNode): Set<string> {
	const mutated = new Set<string>();

	function walk(node: AstNode): void {
		if (isTypeOnlyAstNode(node)) {
			return;
		}
		if (node.type === 'AssignmentExpression' && isAstNode(node.left)) {
			collectMutationRootNames(node.left, mutated);
		} else if (node.type === 'UpdateExpression' && isAstNode(node.argument)) {
			collectMutationRootNames(node.argument, mutated);
		} else if (node.type === 'UnaryExpression' && node.operator === 'delete' && isAstNode(node.argument)) {
			collectMutationRootNames(node.argument, mutated);
		} else if (node.type === 'CallExpression' && isAstNode(node.callee) && Array.isArray(node.arguments) && isAstNode(node.arguments[0])) {
			const callee = unwrapExpression(node.callee);
			if (
				callee.type === 'MemberExpression' &&
				callee.computed !== true &&
				isAstNode(callee.object) &&
				callee.object.type === 'Identifier' &&
				callee.object.name === 'Object' &&
				isAstNode(callee.property) &&
				callee.property.type === 'Identifier' &&
				(callee.property.name === 'assign' || callee.property.name === 'defineProperty' || callee.property.name === 'defineProperties')
			) {
				collectMutationRootNames(node.arguments[0], mutated);
			}
		}
		walkAstChildren(node, walk);
	}

	walk(program);
	return mutated;
}

function isObjectFreezeCall(node: AstNode): AstNode | null {
	if (node.type !== 'CallExpression' || !isAstNode(node.callee) || !Array.isArray(node.arguments) || node.arguments.length !== 1 || !isAstNode(node.arguments[0])) {
		return null;
	}
	const callee = unwrapExpression(node.callee);
	if (
		callee.type === 'MemberExpression' &&
		callee.computed !== true &&
		isAstNode(callee.object) &&
		callee.object.type === 'Identifier' &&
		callee.object.name === 'Object' &&
		isAstNode(callee.property) &&
		callee.property.type === 'Identifier' &&
		callee.property.name === 'freeze'
	) {
		return node.arguments[0];
	}
	return null;
}

function isStaticImmutableExpr(rawNode: AstNode, imports: ReadonlyMap<string, { readonly isDataAsset: boolean }>, consts: ReadonlySet<string>): boolean {
	const node = unwrapExpression(rawNode);
	switch (node.type) {
		case 'Literal':
			return true;
		case 'Identifier':
			return typeof node.name === 'string' && (node.name === 'undefined' || imports.get(node.name)?.isDataAsset === true || consts.has(node.name));
		case 'TemplateLiteral':
			return Array.isArray(node.expressions) && node.expressions.every((sub) => isAstNode(sub) && isStaticImmutableExpr(sub, imports, consts));
		case 'UnaryExpression':
			return node.operator !== 'delete' && isAstNode(node.argument) && isStaticImmutableExpr(node.argument, imports, consts);
		case 'BinaryExpression':
		case 'LogicalExpression':
			return isAstNode(node.left) && isAstNode(node.right) && isStaticImmutableExpr(node.left, imports, consts) && isStaticImmutableExpr(node.right, imports, consts);
		case 'ConditionalExpression':
			return (
				isAstNode(node.test) &&
				isAstNode(node.consequent) &&
				isAstNode(node.alternate) &&
				isStaticImmutableExpr(node.test, imports, consts) &&
				isStaticImmutableExpr(node.consequent, imports, consts) &&
				isStaticImmutableExpr(node.alternate, imports, consts)
			);
		case 'ArrayExpression':
			return (
				Array.isArray(node.elements) &&
				node.elements.every((el) => {
					if (el === null) {
						return true;
					}
					if (!isAstNode(el)) {
						return false;
					}
					if (el.type === 'SpreadElement') {
						return isAstNode(el.argument) && isStaticImmutableExpr(el.argument, imports, consts);
					}
					return isStaticImmutableExpr(el, imports, consts);
				})
			);
		case 'ObjectExpression':
			return (
				Array.isArray(node.properties) &&
				node.properties.every((prop) => {
					if (!isAstNode(prop)) {
						return false;
					}
					if (prop.type === 'SpreadElement') {
						return isAstNode(prop.argument) && isStaticImmutableExpr(prop.argument, imports, consts);
					}
					if ((prop.type !== 'Property' && prop.type !== 'ObjectProperty') || (prop.kind !== undefined && prop.kind !== 'init')) {
						return false;
					}
					if (prop.computed === true && (!isAstNode(prop.key) || !isStaticImmutableExpr(prop.key, imports, consts))) {
						return false;
					}
					return isAstNode(prop.value) && isStaticImmutableExpr(prop.value, imports, consts);
				})
			);
		case 'ChainExpression':
			return isAstNode(node.expression) && isStaticImmutableExpr(node.expression, imports, consts);
		case 'MemberExpression': {
			if (!isAstNode(node.object) || !isStaticImmutableExpr(node.object, imports, consts)) {
				return false;
			}
			if (node.computed === true) {
				return isAstNode(node.property) && isStaticImmutableExpr(node.property, imports, consts);
			}
			return true;
		}
		case 'CallExpression': {
			const frozenArg = isObjectFreezeCall(node);
			return frozenArg !== null && isStaticImmutableExpr(frozenArg, imports, consts);
		}
		default:
			return false;
	}
}

function collectStaticModuleBindings(program: AstNode): StaticModuleBindings {
	const imports = new Map<string, { readonly isDataAsset: boolean }>();
	const consts = new Set<string>();
	if (!Array.isArray(program.body)) {
		return { imports, consts };
	}

	const mutated = collectMutatedIdentifiers(program);

	for (const stmt of program.body) {
		if (!isAstNode(stmt) || stmt.type !== 'ImportDeclaration' || stmt.importKind === 'type') {
			continue;
		}
		const rawSource = isAstNode(stmt.source) && typeof stmt.source.value === 'string' ? stmt.source.value : '';
		const isDataAsset = DATA_ASSET_IMPORT_RE.test(stripIdQuery(rawSource));
		if (!Array.isArray(stmt.specifiers)) {
			continue;
		}
		for (const spec of stmt.specifiers) {
			if (!isAstNode(spec) || spec.importKind === 'type') {
				continue;
			}
			const localName = isAstNode(spec.local) && typeof spec.local.name === 'string' ? spec.local.name : null;
			if (localName !== null && !mutated.has(localName)) {
				imports.set(localName, { isDataAsset });
			}
		}
	}

	for (const stmt of program.body) {
		if (!isAstNode(stmt)) {
			continue;
		}
		const varDecl =
			stmt.type === 'VariableDeclaration'
				? stmt
				: stmt.type === 'ExportNamedDeclaration' && isAstNode(stmt.declaration) && stmt.declaration.type === 'VariableDeclaration'
					? stmt.declaration
					: null;
		if (varDecl === null || varDecl.kind !== 'const' || !Array.isArray(varDecl.declarations)) {
			continue;
		}
		for (const decl of varDecl.declarations) {
			if (!isAstNode(decl) || !isAstNode(decl.id) || decl.id.type !== 'Identifier' || typeof decl.id.name !== 'string' || !isAstNode(decl.init)) {
				continue;
			}
			const name = decl.id.name;
			if (!mutated.has(name) && isStaticImmutableExpr(decl.init, imports, consts)) {
				consts.add(name);
			}
		}
	}

	return { imports, consts };
}

function collectDirectStatementNames(statements: unknown, out: Set<string>): void {
	if (!Array.isArray(statements)) {
		return;
	}
	for (const stmt of statements) {
		if (!isAstNode(stmt)) {
			continue;
		}
		if (stmt.type === 'VariableDeclaration') {
			collectVarDeclNames(stmt, out);
		} else if ((stmt.type === 'FunctionDeclaration' || stmt.type === 'ClassDeclaration') && isAstNode(stmt.id) && typeof stmt.id.name === 'string') {
			out.add(stmt.id.name);
		}
	}
}

interface BindingLookup {
	isStatic(name: string): boolean;
	isNonAssetImport(name: string): boolean;
}

function isStaticMemberRoot(rawNode: AstNode, lookup: BindingLookup): boolean {
	const node = unwrapExpression(rawNode);
	if (node.type === 'Identifier' && typeof node.name === 'string') {
		return lookup.isStatic(node.name) && !lookup.isNonAssetImport(node.name);
	}
	if (node.type === 'Literal' || node.type === 'ObjectExpression' || node.type === 'ArrayExpression' || node.type === 'TemplateLiteral') {
		return true;
	}
	if (node.type === 'ChainExpression' && isAstNode(node.expression)) {
		return isStaticMemberRoot(node.expression, lookup);
	}
	if (node.type === 'MemberExpression' && isAstNode(node.object)) {
		return isStaticMemberRoot(node.object, lookup);
	}
	return false;
}

function analyzeExpression(expr: AstNode, lookup: BindingLookup): ExpressionAnalysis {
	const result: ExpressionAnalysis = { hasDynamicRead: false, hasDisallowedControl: false };

	function walk(node: AstNode): void {
		if (result.hasDisallowedControl || isTypeOnlyAstNode(node)) {
			return;
		}
		const kind = node.type;
		if (kind === 'ArrowFunctionExpression' || kind === 'FunctionExpression' || kind === 'ClassExpression' || kind === 'JSXElement' || kind === 'JSXFragment') {
			return;
		}
		if (kind === 'AwaitExpression' || kind === 'YieldExpression') {
			result.hasDisallowedControl = true;
			return;
		}
		if (kind === 'ThisExpression') {
			result.hasDynamicRead = true;
			return;
		}
		if (kind === 'Identifier') {
			const name = typeof node.name === 'string' ? node.name : '';
			if (name !== 'undefined' && !lookup.isStatic(name)) {
				result.hasDynamicRead = true;
			}
			return;
		}
		if (kind === 'MemberExpression') {
			if (!isAstNode(node.object) || !isStaticMemberRoot(node.object, lookup)) {
				result.hasDynamicRead = true;
			}
			if (isAstNode(node.object)) {
				walk(node.object);
			}
			if (node.computed === true && isAstNode(node.property)) {
				walk(node.property);
			}
			return;
		}
		if (kind === 'CallExpression' || kind === 'OptionalCallExpression' || kind === 'NewExpression' || kind === 'TaggedTemplateExpression') {
			result.hasDynamicRead = true;
			if (isAstNode(node.callee)) {
				walk(node.callee);
			}
			if (isAstNode(node.tag)) {
				walk(node.tag);
			}
			if (Array.isArray(node.arguments)) {
				for (const arg of node.arguments) {
					if (isAstNode(arg)) {
						walk(arg);
					}
				}
			}
			if (isAstNode(node.quasi)) {
				walk(node.quasi);
			}
			return;
		}
		if (kind === 'Property' || kind === 'ObjectProperty') {
			if (node.computed === true && isAstNode(node.key)) {
				walk(node.key);
			}
			if (isAstNode(node.value)) {
				walk(node.value);
			}
			return;
		}
		if (kind === 'TemplateLiteral') {
			if (Array.isArray(node.expressions)) {
				for (const sub of node.expressions) {
					if (isAstNode(sub)) {
						walk(sub);
					}
				}
			}
			return;
		}
		walkAstChildren(node, walk);
	}

	walk(expr);
	return result;
}

function shouldWrapExpression(expr: AstNode, attrName: string | null, isComponentElement: boolean, lookup: BindingLookup): boolean {
	if (attrName !== null && isComponentElement) {
		return false;
	}

	const unwrapped = unwrapExpression(expr);
	const kind = unwrapped.type;

	if (
		kind === 'JSXEmptyExpression' ||
		kind === 'ArrowFunctionExpression' ||
		kind === 'FunctionExpression' ||
		kind === 'Literal' ||
		kind === 'Identifier' ||
		kind === 'JSXElement' ||
		kind === 'JSXFragment'
	) {
		return false;
	}

	const analysis = analyzeExpression(unwrapped, lookup);
	return !analysis.hasDisallowedControl && analysis.hasDynamicRead;
}

function needsArrowParens(expr: AstNode, source: string): boolean {
	if (expr.type === 'ObjectExpression' || expr.type === 'SequenceExpression') {
		return true;
	}
	const snippet = source.slice(expr.start, expr.end).trimStart();
	return snippet.startsWith('{');
}

export function transformKelvaJsx(code: string, id = 'file.tsx'): KelvaJsxTransformResult | null {
	if (!code.includes('<') || !code.includes('{')) {
		return null;
	}

	const cleanId = stripIdQuery(id);
	const lang = cleanId.endsWith('.jsx') ? 'jsx' : 'tsx';
	const program = parseAst(code, { lang, preserveParens: true }, cleanId) as unknown as AstNode;
	const staticBindings = collectStaticModuleBindings(program);
	const shadowCounts = new Map<string, number>();

	const lookup: BindingLookup = {
		isStatic(name: string): boolean {
			if ((shadowCounts.get(name) ?? 0) > 0) {
				return false;
			}
			return staticBindings.imports.has(name) || staticBindings.consts.has(name);
		},
		isNonAssetImport(name: string): boolean {
			if ((shadowCounts.get(name) ?? 0) > 0) {
				return false;
			}
			const imp = staticBindings.imports.get(name);
			return imp !== undefined && !imp.isDataAsset;
		},
	};

	function withShadowed(names: ReadonlySet<string>, fn: () => void): void {
		if (names.size === 0) {
			fn();
			return;
		}
		for (const name of names) {
			shadowCounts.set(name, (shadowCounts.get(name) ?? 0) + 1);
		}
		try {
			fn();
		} finally {
			for (const name of names) {
				const next = (shadowCounts.get(name) ?? 1) - 1;
				if (next <= 0) {
					shadowCounts.delete(name);
				} else {
					shadowCounts.set(name, next);
				}
			}
		}
	}

	const edits: WrapEdit[] = [];

	function visitJsxChildren(children: unknown): void {
		if (!Array.isArray(children)) {
			return;
		}
		for (const child of children) {
			if (!isAstNode(child)) {
				continue;
			}
			if (child.type === 'JSXExpressionContainer' && isAstNode(child.expression)) {
				const expr = child.expression;
				if (shouldWrapExpression(expr, null, false, lookup)) {
					edits.push({ start: expr.start, end: expr.end, wrapParens: needsArrowParens(expr, code) });
				}
				visit(expr);
			} else {
				visit(child);
			}
		}
	}

	function visit(node: AstNode): void {
		if (isTypeOnlyAstNode(node)) {
			return;
		}

		if (node.type === 'FunctionDeclaration' || node.type === 'FunctionExpression' || node.type === 'ArrowFunctionExpression') {
			const locals = new Set<string>();
			if (node.type === 'FunctionExpression' && isAstNode(node.id) && typeof node.id.name === 'string') {
				locals.add(node.id.name);
			}
			if (Array.isArray(node.params)) {
				for (const param of node.params) {
					if (isAstNode(param)) {
						collectPatternNames(param, locals);
					}
				}
			}
			if (isAstNode(node.body)) {
				collectHoistedVarNames(node.body, locals);
				if (node.body.type === 'BlockStatement') {
					collectDirectStatementNames(node.body.body, locals);
				}
			}
			withShadowed(locals, () => {
				if (Array.isArray(node.params)) {
					for (const param of node.params) {
						if (isAstNode(param)) {
							visit(param);
						}
					}
				}
				if (isAstNode(node.body)) {
					if (node.body.type === 'BlockStatement' && Array.isArray(node.body.body)) {
						for (const stmt of node.body.body) {
							if (isAstNode(stmt)) {
								visit(stmt);
							}
						}
					} else {
						visit(node.body);
					}
				}
			});
			return;
		}

		if (node.type === 'BlockStatement') {
			const locals = new Set<string>();
			collectDirectStatementNames(node.body, locals);
			withShadowed(locals, () => {
				if (Array.isArray(node.body)) {
					for (const stmt of node.body) {
						if (isAstNode(stmt)) {
							visit(stmt);
						}
					}
				}
			});
			return;
		}

		if (node.type === 'ForStatement' || node.type === 'ForInStatement' || node.type === 'ForOfStatement') {
			const locals = new Set<string>();
			const initOrLeft = isAstNode(node.init) ? node.init : isAstNode(node.left) ? node.left : null;
			if (initOrLeft !== null && initOrLeft.type === 'VariableDeclaration') {
				collectVarDeclNames(initOrLeft, locals);
			}
			withShadowed(locals, () => {
				walkAstChildren(node, visit);
			});
			return;
		}

		if (node.type === 'CatchClause') {
			const locals = new Set<string>();
			if (isAstNode(node.param)) {
				collectPatternNames(node.param, locals);
			}
			withShadowed(locals, () => {
				walkAstChildren(node, visit);
			});
			return;
		}

		if (node.type === 'JSXElement') {
			const opening = isAstNode(node.openingElement) ? node.openingElement : undefined;
			const isComponentElement = !isIntrinsicOpeningName(opening !== undefined && isAstNode(opening.name) ? opening.name : undefined);

			if (opening !== undefined && Array.isArray(opening.attributes)) {
				for (const attr of opening.attributes) {
					if (!isAstNode(attr)) {
						continue;
					}
					if (attr.type === 'JSXAttribute') {
						const attrName = getJsxAttrName(attr);
						const attrValue = isAstNode(attr.value) ? attr.value : null;
						if (attrValue !== null && attrValue.type === 'JSXExpressionContainer' && isAstNode(attrValue.expression)) {
							const expr = attrValue.expression;
							if (attrName !== null && !isSkippedAttrName(attrName) && shouldWrapExpression(expr, attrName, isComponentElement, lookup)) {
								edits.push({ start: expr.start, end: expr.end, wrapParens: needsArrowParens(expr, code) });
							}
							visit(expr);
						} else if (attrValue !== null) {
							visit(attrValue);
						}
					} else {
						visit(attr);
					}
				}
			}

			visitJsxChildren(node.children);
			return;
		}

		if (node.type === 'JSXFragment') {
			visitJsxChildren(node.children);
			return;
		}

		walkAstChildren(node, visit);
	}

	visit(program);

	if (edits.length === 0) {
		return null;
	}

	const s = new MagicString(code);
	for (const edit of edits) {
		if (edit.wrapParens) {
			s.appendLeft(edit.start, '() => (');
			s.prependRight(edit.end, ')');
		} else {
			s.appendLeft(edit.start, '() => ');
		}
	}

	const map = s.generateMap({ hires: true, source: cleanId });
	if (cleanId.endsWith('.mdx')) {
		return { code: s.toString(), map, moduleType: 'tsx' };
	}

	return { code: s.toString(), map };
}

export function kelvaJsx(options: KelvaJsxOptions = {}): Plugin {
	const include = options.include ?? DEFAULT_INCLUDE;
	const exclude = options.exclude ?? DEFAULT_EXCLUDE;
	const allowVirtualPrefixes = options.allowVirtualPrefixes ?? DEFAULT_VIRTUAL_PREFIXES;

	return {
		name: 'kelva-jsx',
		enforce: 'pre',
		transform(code, id) {
			let normalizedId = id;
			if (id.startsWith('\0')) {
				const allowed = allowVirtualPrefixes.some((prefix) => id.startsWith(prefix));
				if (!allowed) {
					return null;
				}
				normalizedId = id.slice(1);
			}
			const cleanId = stripIdQuery(normalizedId);
			if (!matchesPattern(cleanId, include) || matchesPattern(cleanId, exclude)) {
				return null;
			}
			return transformKelvaJsx(code, cleanId);
		},
	};
}
