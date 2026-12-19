import type { SourceMap } from 'magic-string';
import type { Plugin } from 'vite';

import MagicString from 'magic-string';
import { parseAst } from 'rolldown/parseAst';

import type { AstNode } from './ast';

import { isAstNode, unwrapExpression, walkAstChildren } from './ast';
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

const DEFAULT_INCLUDE = /\.(?:[jt]sx|mdx)$/;
const DEFAULT_VIRTUAL_PREFIXES: readonly string[] = ['\0virtual:kelva/chunk/', '\0kelva:split:'];

function isEventPropName(name: string): boolean {
	if (name.length <= 3) {
		return false;
	}
	const c2 = name.charCodeAt(2);
	return name.charCodeAt(0) === 111 && name.charCodeAt(1) === 110 && c2 >= 65 && c2 <= 90 && name.charCodeAt(name.length - 1) === 36;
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
	if (nameNode.type === 'JSXIdentifier' && typeof nameNode.name === 'string' && nameNode.name.length > 0) {
		const first = nameNode.name.charCodeAt(0);
		return (first >= 97 && first <= 122) || nameNode.name.includes('-');
	}
	return false;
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

function analyzeExpression(expr: AstNode): ExpressionAnalysis {
	const result: ExpressionAnalysis = { hasDynamicRead: false, hasDisallowedControl: false };

	function walk(node: AstNode): void {
		if (result.hasDisallowedControl) {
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
			if (node.name !== 'undefined') {
				result.hasDynamicRead = true;
			}
			return;
		}
		if (kind === 'MemberExpression') {
			result.hasDynamicRead = true;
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

function shouldWrapExpression(expr: AstNode, attrName: string | null, isComponentElement: boolean): boolean {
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

	const analysis = analyzeExpression(unwrapped);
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
				if (shouldWrapExpression(expr, null, false)) {
					edits.push({ start: expr.start, end: expr.end, wrapParens: needsArrowParens(expr, code) });
				}
				visit(expr);
			} else {
				visit(child);
			}
		}
	}

	function visit(node: AstNode): void {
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
							if (attrName !== null && !isSkippedAttrName(attrName) && shouldWrapExpression(expr, attrName, isComponentElement)) {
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
