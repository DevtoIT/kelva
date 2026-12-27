import type { Signal } from '@kelva/core';

import { createContext, signal, useContext } from '@kelva/core';

export interface SpaThemeContextValue {
	readonly theme: Signal<'light' | 'dark'>;
	readonly toggle: () => void;
}

const fallbackTheme = signal<'light' | 'dark'>('light');

export const SpaThemeContext = createContext<SpaThemeContextValue>({ theme: fallbackTheme, toggle: () => {} });

export function useSpaTheme(): SpaThemeContextValue {
	return useContext(SpaThemeContext);
}
