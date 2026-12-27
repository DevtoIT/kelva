export interface AstNode {
	readonly type: string;
	readonly start: number;
	readonly end: number;
	readonly [key: string]: unknown;
}

export interface ImportSpecifierBinding {
	readonly kind: 'default' | 'named' | 'namespace';
	readonly local: string;
	readonly imported: string;
	readonly source: string;
}

const TS_EXPRESSION_WRAPPERS = new Set([
	'ParenthesizedExpression',
	'TSAsExpression',
	'TSSatisfiesExpression',
	'TSNonNullExpression',
	'TSTypeAssertion',
	'TSInstantiationExpression',
]);

export const IGNORED_AST_KEYS = new Set([
	'type',
	'start',
	'end',
	'loc',
	'range',
	'typeAnnotation',
	'typeArguments',
	'typeParameters',
	'returnType',
	'superTypeArguments',
	'implements',
]);

export function isTypeOnlyAstNode(node: AstNode): boolean {
	const t = node.type;
	return (
		t.startsWith('TS') &&
		t !== 'TSAsExpression' &&
		t !== 'TSSatisfiesExpression' &&
		t !== 'TSNonNullExpression' &&
		t !== 'TSTypeAssertion' &&
		t !== 'TSInstantiationExpression' &&
		t !== 'TSEnumDeclaration' &&
		t !== 'TSModuleDeclaration' &&
		t !== 'TSParameterProperty'
	);
}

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

export function collectPatternNames(pattern: AstNode, out: Set<string>): void {
	if (pattern.type === 'Identifier' && typeof pattern.name === 'string') {
		out.add(pattern.name);
		return;
	}
	if (pattern.type === 'TSParameterProperty' && isAstNode(pattern.parameter)) {
		collectPatternNames(pattern.parameter, out);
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

export function detectAstLang(filePath: string): 'tsx' | 'ts' | 'jsx' | 'js' {
	if (filePath.endsWith('.ts')) {
		return 'ts';
	}
	if (filePath.endsWith('.jsx')) {
		return 'jsx';
	}
	if (filePath.endsWith('.js') || filePath.endsWith('.mjs')) {
		return 'js';
	}
	return 'tsx';
}

export function isIntrinsicJsxTag(name: string): boolean {
	if (name.length === 0) {
		return true;
	}
	const first = name.charCodeAt(0);
	return (first >= 97 && first <= 122) || name.includes('-');
}

export function getStaticPropertyKeyName(key: unknown, computed: boolean): string | null {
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

export function collectVarDeclNames(stmt: AstNode, out: Set<string>): void {
	if (!Array.isArray(stmt.declarations)) {
		return;
	}
	for (const decl of stmt.declarations) {
		if (isAstNode(decl) && isAstNode(decl.id)) {
			collectPatternNames(decl.id, out);
		}
	}
}

export function collectHoistedVarNames(root: AstNode, out: Set<string>): void {
	function walk(node: AstNode): void {
		if (isTypeOnlyAstNode(node) || node.type === 'FunctionDeclaration' || node.type === 'FunctionExpression' || node.type === 'ArrowFunctionExpression') {
			return;
		}
		if (node.type === 'VariableDeclaration' && node.kind === 'var') {
			collectVarDeclNames(node, out);
		}
		walkAstChildren(node, walk);
	}

	walkAstChildren(root, walk);
}

export function forEachValueImport(stmt: AstNode, visit: (binding: ImportSpecifierBinding, spec: AstNode) => void): void {
	if (stmt.type !== 'ImportDeclaration' || stmt.importKind === 'type' || !Array.isArray(stmt.specifiers)) {
		return;
	}
	const source = isAstNode(stmt.source) && typeof stmt.source.value === 'string' ? stmt.source.value : null;
	if (source === null) {
		return;
	}
	for (const spec of stmt.specifiers) {
		if (!isAstNode(spec) || spec.importKind === 'type') {
			continue;
		}
		const local = isAstNode(spec.local) && typeof spec.local.name === 'string' ? spec.local.name : null;
		if (local === null) {
			continue;
		}
		if (spec.type === 'ImportSpecifier') {
			const imported =
				isAstNode(spec.imported) && typeof spec.imported.name === 'string'
					? spec.imported.name
					: isAstNode(spec.imported) && typeof spec.imported.value === 'string'
						? spec.imported.value
						: local;
			visit({ kind: 'named', local, imported, source }, spec);
		} else if (spec.type === 'ImportDefaultSpecifier') {
			visit({ kind: 'default', local, imported: 'default', source }, spec);
		} else if (spec.type === 'ImportNamespaceSpecifier') {
			visit({ kind: 'namespace', local, imported: '*', source }, spec);
		}
	}
}

export function formatImportStatements(bindings: Iterable<ImportSpecifierBinding>): string[] {
	const bySource = new Map<string, ImportSpecifierBinding[]>();
	for (const b of bindings) {
		let list = bySource.get(b.source);
		if (list === undefined) {
			list = [];
			bySource.set(b.source, list);
		}
		if (!list.some((existing) => existing.local === b.local)) {
			list.push(b);
		}
	}
	const lines: string[] = [];
	for (const [source, list] of bySource) {
		const ns = list.find((b) => b.kind === 'namespace');
		const def = list.find((b) => b.kind === 'default');
		const named = list.filter((b) => b.kind === 'named');
		if (ns !== undefined) {
			lines.push(`import * as ${ns.local} from ${JSON.stringify(source)};`);
		}
		if (def !== undefined || named.length > 0) {
			const parts: string[] = [];
			if (def !== undefined) {
				parts.push(def.local);
			}
			if (named.length > 0) {
				parts.push(`{ ${named.map((b) => (b.imported === b.local ? b.local : `${b.imported} as ${b.local}`)).join(', ')} }`);
			}
			lines.push(`import ${parts.join(', ')} from ${JSON.stringify(source)};`);
		}
	}
	return lines;
}
