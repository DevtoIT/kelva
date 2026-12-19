export const TAB_BTN_CLASS =
	'cursor-pointer -mb-[1.5px] border-[1.5px] border-b-0 border-transparent px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] text-dim transition hover:text-ink aria-[selected=true]:border-ink aria-[selected=true]:bg-paper aria-[selected=true]:text-ink aria-[selected=true]:shadow-[inset_0_3px_0_var(--accent)]';

export interface LineMapping {
	r: readonly number[];
	k: string;
	v: string;
}

export const RS_MAP: Record<number, LineMapping> = {
	3: { r: [2], k: 'TSX 3 -> Rust 2', v: 'Component lowers to a plain streaming function. No virtual DOM.' },
	4: { r: [3], k: 'TSX 4 -> Rust 3', v: 'signal(0) allocates a typed slot in the binary KBP frame.' },
	5: { r: [4, 5], k: 'TSX 5 -> Rust 4-5', v: 'computed() evaluates on the server and registers its reactive dependency.' },
	7: { r: [6, 7], k: 'TSX 7 -> Rust 6-7', v: 'lazy$() handler leaves the server and becomes chunk id "counter#h0".' },
	8: { r: [8, 9], k: 'TSX 8 -> Rust 8-9', v: 'Text bindings map signal slots directly to DOM text nodes.' },
	9: { r: [10, 11], k: 'TSX 9 -> Rust 10-11', v: 'Static closing tag streams as raw bytes.' },
};

export const IR_MAP: Record<number, LineMapping> = {
	3: { r: [2], k: 'TSX 3 -> IR 2', v: 'Any ViewPlugin receives a flat list of typed streaming ops.' },
	4: { r: [3], k: 'TSX 4 -> IR 3', v: 'alloc_signal tells the target language to reserve a KBP slot.' },
	5: { r: [4], k: 'TSX 5 -> IR 4', v: 'computed emits its symbol and dependency list for client resumption.' },
	7: { r: [5, 6], k: 'TSX 7 -> IR 5-6', v: 'Handlers are split by Vite; the server only emits the chunk reference.' },
	8: { r: [7, 8, 9], k: 'TSX 8 -> IR 7-9', v: 'Text expressions lower to raw writes and signal bindings.' },
	9: { r: [10], k: 'TSX 9 -> IR 10', v: 'close_tag ends the element stream.' },
};

export function getMappingKey(mode: string, selectedLine: number): string {
	const table = mode === 'rs' ? RS_MAP : IR_MAP;
	return table[selectedLine]?.k ?? '';
}

export function getMappingText(mode: string, selectedLine: number): string {
	const table = mode === 'rs' ? RS_MAP : IR_MAP;
	return table[selectedLine]?.v ?? '';
}

const SVG_NS = 'http://www.w3.org/2000/svg';

export function updateConnector(mode: string, selectedLine: number): void {
	const svg = document.querySelector<SVGSVGElement>('[data-compiler-conn]');
	const tsPane = document.querySelector<HTMLElement>('[data-compiler-ts]');
	const outPane = document.querySelector<HTMLElement>('[data-compiler-out]');
	if (!svg || !tsPane || !outPane || !svg.parentElement?.offsetWidth) {
		return;
	}
	const table = mode === 'rs' ? RS_MAP : IR_MAP;
	const entry = table[selectedLine];
	if (!entry) {
		svg.replaceChildren();
		return;
	}
	const a = tsPane.querySelector<HTMLElement>(`[data-l="${selectedLine}"]`);
	const rFirst = outPane.querySelector<HTMLElement>(`[data-mode="${mode}"] [data-r="${entry.r[0]}"]`);
	const rLast = outPane.querySelector<HTMLElement>(`[data-mode="${mode}"] [data-r="${entry.r[entry.r.length - 1]}"]`);
	if (!a || !rFirst || !rLast) {
		svg.replaceChildren();
		return;
	}
	const box = svg.getBoundingClientRect();
	const w = box.width;
	const ar = a.getBoundingClientRect();
	const f = rFirst.getBoundingClientRect();
	const l = rLast.getBoundingClientRect();
	const y1 = (ar.top + ar.bottom) / 2 - box.top;
	const y2 = (f.top + l.bottom) / 2 - box.top;

	const path = document.createElementNS(SVG_NS, 'path');
	path.setAttribute('d', `M0 ${y1}C${w * 0.5} ${y1} ${w * 0.5} ${y2} ${w} ${y2}`);
	path.setAttribute('fill', 'none');
	path.setAttribute('stroke', 'var(--accent)');
	path.setAttribute('stroke-width', '1.6');

	const c1 = document.createElementNS(SVG_NS, 'circle');
	c1.setAttribute('cx', '2');
	c1.setAttribute('cy', String(y1));
	c1.setAttribute('r', '2.8');
	c1.setAttribute('fill', 'var(--accent)');

	const c2 = document.createElementNS(SVG_NS, 'circle');
	c2.setAttribute('cx', String(w - 2));
	c2.setAttribute('cy', String(y2));
	c2.setAttribute('r', '2.8');
	c2.setAttribute('fill', 'var(--accent)');

	svg.replaceChildren(path, c1, c2);
}
