interface KelvaTrustedTypesPolicy {
	createHTML(s: string): string;
	createScript(s: string): string;
	createScriptURL(s: string): string;
}

interface KelvaTrustedTypesGlobal {
	__KELVA__?: { scopes?: Map<number, unknown>; _tt?: (s: string) => string; _tj?: (s: string) => string; _tu?: (s: string) => string };
	trustedTypes?: { createPolicy(name: string, rules: KelvaTrustedTypesPolicy): KelvaTrustedTypesPolicy };
}

function ensureTrustedTypes(): { readonly _tt: (s: string) => string; readonly _tj: (s: string) => string; readonly _tu: (s: string) => string } {
	const g = globalThis as unknown as KelvaTrustedTypesGlobal;
	const existing = g.__KELVA__;
	if (existing?._tt !== undefined && existing._tj !== undefined && existing._tu !== undefined) {
		return { _tt: existing._tt, _tj: existing._tj, _tu: existing._tu };
	}
	let policy: KelvaTrustedTypesPolicy | undefined;
	try {
		policy = g.trustedTypes?.createPolicy('kelva', { createHTML: (s) => s, createScript: (s) => s, createScriptURL: (s) => s });
	} catch {}
	const _tt: (s: string) => string = existing?._tt ?? (policy ? (s) => policy.createHTML(s) : (s) => s);
	const _tj: (s: string) => string = existing?._tj ?? (policy ? (s) => policy.createScript(s) : (s) => s);
	const _tu: (s: string) => string = existing?._tu ?? (policy ? (s) => policy.createScriptURL(s) : (s) => s);
	if (existing !== undefined) {
		existing._tt = _tt;
		existing._tj = _tj;
		existing._tu = _tu;
	} else {
		g.__KELVA__ = { scopes: new Map<number, unknown>(), _tt, _tj, _tu };
	}
	return { _tt, _tj, _tu };
}

export function toTrustedHtml(html: string): string {
	return ensureTrustedTypes()._tt(html);
}

export function toTrustedScript(script: string): string {
	return ensureTrustedTypes()._tj(script);
}

export function toTrustedScriptUrl(url: string): string {
	return ensureTrustedTypes()._tu(url);
}
