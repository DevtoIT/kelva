export function normalizeBase(base?: string): string {
	if (base === undefined || base === '' || base === '/') {
		return '';
	}
	const collapsed = base.replace(/\/+/g, '/').replace(/^\/+|\/+$/g, '');
	return collapsed === '' ? '' : `/${collapsed}`;
}

export function normalizePathname(pathname: string): string {
	const collapsed = pathname.replace(/\/+/g, '/');
	if (collapsed === '' || collapsed === '/') {
		return '/';
	}
	const withLeading = collapsed.startsWith('/') ? collapsed : `/${collapsed}`;
	return withLeading.length > 1 && withLeading.endsWith('/') ? withLeading.slice(0, -1) : withLeading;
}

export function joinBase(href: string, base: string): string {
	if (base === '') {
		return href;
	}
	if (href === '/') {
		return base;
	}
	if (href.startsWith('/?') || href.startsWith('/#')) {
		return `${base}${href.slice(1)}`;
	}
	if (href.startsWith('/')) {
		return `${base}${href}`;
	}
	return `${base}/${href}`;
}

export function isLinkActive(currentPathname: string, targetPathname: string, exact = false): boolean {
	if (exact || targetPathname === '/') {
		return currentPathname === targetPathname;
	}
	return currentPathname === targetPathname || currentPathname.startsWith(`${targetPathname}/`);
}

export function isModifiedClick(event: MouseEvent): boolean {
	return event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey;
}
