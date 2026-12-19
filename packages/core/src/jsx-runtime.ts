import type { JSX } from './jsx-types';
import type { KelvaElement, KelvaNode } from './types';

import { ELEMENT_TYPE, Fragment } from './types';

export type { JSX, KelvaElement, KelvaNode };
export { Fragment };

export function jsx(type: KelvaElement['type'], props: Record<string, unknown> | null, key?: string | number | bigint | null): KelvaElement {
	return { $$typeof: ELEMENT_TYPE, type, props: props ?? {}, key };
}

export const jsxs = jsx;
export const jsxDEV = jsx;
