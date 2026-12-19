export interface AstNode {
	readonly type: string;
	readonly start: number;
	readonly end: number;
	readonly [key: string]: unknown;
}

const TS_EXPRESSION_WRAPPERS = new Set([
	'ParenthesizedExpression',
	'TSAsExpression',
	'TSSatisfiesExpression',
	'TSNonNullExpression',
	'TSTypeAssertion',
	'TSInstantiationExpression',
]);

export const IGNORED_AST_KEYS = new Set(['type', 'start', 'end', 'loc', 'range', 'typeAnnotation', 'typeArguments', 'typeParameters', 'returnType']);

export function isAstNode(value: unknown): value is AstNode {
	return typeof value === 'object' && value !== null && typeof (value as { type?: unknown }).type === 'string';
}

export function walkAstChildren(node: AstNode, visit: (child: AstNode) => void): void {
	for (const [key, value] of Object.entries(node)) {
		if (IGNORED_AST_KEYS.has(key)) {
			continue;
		}
		if (isAstNode(value)) {
			visit(value);
		} else if (Array.isArray(value)) {
			for (const item of value) {
				if (isAstNode(item)) {
					visit(item);
				}
			}
		}
	}
}

export function unwrapExpression(node: AstNode): AstNode {
	let current = node;
	while (TS_EXPRESSION_WRAPPERS.has(current.type) && isAstNode(current.expression)) {
		current = current.expression;
	}
	return current;
}
