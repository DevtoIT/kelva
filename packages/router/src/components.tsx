import type { Component, KelvaNode, MaybeSignal, Signal } from '@kelva/core';

import { computed, effectClient, isSignal, onMountClient, ref } from '@kelva/core';
import { getCurrentScope } from '@kelva/core/internal';

import type { LinkProps, RouteComponentProps, RouteMatch, RouterInstance, RouterProps, SlotProps } from './types';

import { findRouterContext, findSlotContext, setRouterContext, setSlotContext } from './context';
import { applyDocumentHead, cleanupDocumentHead } from './head';
import { buildPath, formatSearch, parseLocation } from './matcher';
import { isConstrainedNetwork } from './prefetch';
import { createRouter, getRouterSlotToken, observeRouterVisibleLink, performFullDocumentFallback } from './router';
import { isLinkActive, isModifiedClick, normalizePathname } from './url';

const HOVER_DWELL_MS = 65;

interface RouteSlotProps {
	readonly router: RouterInstance;
	readonly depth: number;
	readonly fallback?: KelvaNode | (() => KelvaNode);
}

const RouteSlot: Component<RouteSlotProps> = (props) => {
	const scope = getCurrentScope();
	if (scope !== null) {
		setSlotContext(scope, { router: props.router, depth: props.depth });
	}

	const routerCtx = findRouterContext(scope);
	const slotToken = getRouterSlotToken(props.router, props.depth);
	const slotMatch = computed<RouteMatch | null>(() => props.router.matches.value[props.depth] ?? null);

	const slotNode = computed<KelvaNode>(() => {
		const token = slotToken.value;
		if (token === null) {
			return null;
		}
		if (token.kind === 'not-found') {
			const notFound = routerCtx?.notFound;
			if (typeof notFound === 'function') {
				const NotFoundComponent = notFound as Component<Record<string, never>>;
				return <NotFoundComponent />;
			}
			return notFound ?? null;
		}
		if (token.kind === 'loading') {
			const fallback = props.fallback ?? routerCtx?.fallback;
			return typeof fallback === 'function' ? fallback() : (fallback ?? null);
		}
		if (token.kind === 'error') {
			const message = token.error instanceof Error && token.error.message.length > 0 ? token.error.message : 'Failed to load route';
			return (
				<div role="alert" data-kv-error="">
					{message}
				</div>
			);
		}
		if (token.kind === 'passthrough') {
			return <Slot />;
		}
		const RouteComp = token.component as Component<RouteComponentProps>;
		return <RouteComp params={props.router.params} match={slotMatch} />;
	});

	return slotNode;
};

export const Router: Component<RouterProps> = (props) => {
	const router =
		props.router !== undefined
			? props.router
			: createRouter({
					routes: props.routes,
					base: props.base,
					transport: props.transport,
					initialUrl: props.initialUrl,
					speculationRules: props.speculationRules,
					viewTransition: props.viewTransition,
				});
	const scope = getCurrentScope();
	if (scope !== null) {
		setRouterContext(scope, { router, fallback: props.fallback, notFound: props.notFound });
	}

	const initialTitle = typeof document !== 'undefined' ? document.title : '';
	const managedHeadElements = new Map<string, Element>();

	onMountClient(() => {
		const detach = router.attach();
		return () => {
			detach();
			cleanupDocumentHead(initialTitle, managedHeadElements);
		};
	});

	effectClient(() => {
		applyDocumentHead(router.head.value, initialTitle, managedHeadElements);
	});

	return <RouteSlot router={router} depth={0} fallback={props.fallback} />;
};

export const Slot: Component<SlotProps> = (props) => {
	const slotCtx = findSlotContext();
	if (slotCtx === null) {
		throw new Error('<Slot> must be rendered inside a <Router> route');
	}
	return <RouteSlot router={slotCtx.router} depth={slotCtx.depth + 1} fallback={props.fallback} />;
};

function unwrapMaybeSignal<T>(value: MaybeSignal<T>): T {
	if (isSignal(value)) {
		return value.value;
	}
	return typeof value === 'function' ? (value as () => T)() : value;
}

function isExternalUrl(raw: string): boolean {
	const trimmed = raw.trim();
	if (/^[a-zA-Z][a-zA-Z\d+\-.]*:/.test(trimmed) || trimmed.startsWith('//')) {
		if (typeof window === 'undefined') {
			return true;
		}
		try {
			const parsed = new URL(trimmed, window.location.href);
			return (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') || parsed.origin !== window.location.origin;
		} catch {
			return true;
		}
	}
	return false;
}

function buildTargetPath<Path extends string>(props: LinkProps<Path>): string {
	const raw = props.to ?? props.href ?? '/';
	if (isExternalUrl(raw)) {
		return raw;
	}
	const built = props.params !== undefined ? buildPath(raw as string, props.params as Record<string, string | number>, props.search) : `${raw}${formatSearch(props.search)}`;
	if (props.hash === undefined || props.hash === '') {
		return built;
	}
	const hash = props.hash.startsWith('#') ? props.hash : `#${props.hash}`;
	return `${built}${hash}`;
}

export function Link<Path extends string = string>(props: LinkProps<Path>): KelvaNode {
	const {
		to: _to,
		href: _href,
		params: _params,
		search: _search,
		hash: _hash,
		replace,
		state,
		activeClass,
		exact,
		prefetch = 'hover',
		router: explicitRouter,
		class: classProp,
		className: classNameProp,
		ref: externalRef,
		onClick$,
		onPointerEnter$,
		onPointerLeave$,
		onFocus$,
		onTouchStart$,
		children,
		...anchorProps
	} = props;

	const router = explicitRouter ?? findRouterContext()?.router ?? null;
	const targetPath = buildTargetPath(props);
	const external = isExternalUrl(targetPath);
	const resolvedHref = external || router === null ? targetPath : router.resolveHref(targetPath);
	const normalizedTargetPathname = router !== null && !external ? normalizePathname(parseLocation(targetPath, router.location.peek().pathname, router.base).pathname) : null;

	const anchorRef = ref<HTMLAnchorElement>();

	if (externalRef !== undefined && isSignal(externalRef)) {
		const targetRef = externalRef as Signal<HTMLAnchorElement | null>;
		onMountClient(() => {
			targetRef.value = anchorRef.value;
			return () => {
				if (targetRef.peek() === anchorRef.peek()) {
					targetRef.value = null;
				}
			};
		});
	}

	let hoverTimer: ReturnType<typeof setTimeout> | null = null;

	const clearHoverTimer = (): void => {
		if (hoverTimer !== null) {
			clearTimeout(hoverTimer);
			hoverTimer = null;
		}
	};

	const triggerPrefetch = (): void => {
		if (router !== null && !external && !isConstrainedNetwork()) {
			void router.prefetch(targetPath);
		}
	};

	if (prefetch === 'hover' && !external && router !== null) {
		onMountClient(() => clearHoverTimer);
	}

	if (prefetch === 'visible' && !external && router !== null) {
		onMountClient(() => {
			const el = anchorRef.value;
			if (el === null) {
				return;
			}
			return observeRouterVisibleLink(router, el, triggerPrefetch);
		});
	}

	const activeSignal =
		router !== null && normalizedTargetPathname !== null ? computed<boolean>(() => isLinkActive(router.location.value.pathname, normalizedTargetPathname, exact === true)) : null;

	const baseClass = classProp ?? classNameProp;
	const combinedClass =
		activeClass !== undefined && activeClass !== '' && activeSignal !== null
			? computed<string | undefined>(() => {
					const base = baseClass === undefined ? undefined : unwrapMaybeSignal(baseClass);
					const baseStr = typeof base === 'string' && base.length > 0 ? base : '';
					if (!activeSignal.value) {
						return baseStr === '' ? undefined : baseStr;
					}
					return baseStr === '' ? activeClass : `${baseStr} ${activeClass}`;
				})
			: baseClass;

	const ariaCurrent = anchorProps['aria-current'] ?? (activeSignal !== null ? computed<string | undefined>(() => (activeSignal.value ? 'page' : undefined)) : undefined);

	const handleClick = (event: MouseEvent): void => {
		onClick$?.(event);
		if (event.defaultPrevented || isModifiedClick(event) || external || router === null) {
			return;
		}
		const targetAttr = anchorProps.target === undefined ? undefined : unwrapMaybeSignal(anchorProps.target);
		if (targetAttr !== undefined && targetAttr !== null && targetAttr !== '' && targetAttr !== '_self') {
			return;
		}
		const downloadAttr = anchorProps.download === undefined ? undefined : unwrapMaybeSignal(anchorProps.download);
		if (downloadAttr !== undefined && downloadAttr !== null && downloadAttr !== false) {
			return;
		}
		event.preventDefault();
		void router.navigate(targetPath, { replace, state }).catch(() => {
			performFullDocumentFallback(resolvedHref, replace === true);
		});
	};

	const handlePointerEnter = (event: PointerEvent): void => {
		onPointerEnter$?.(event);
		if (prefetch === 'hover' && !external && router !== null && !isConstrainedNetwork()) {
			clearHoverTimer();
			hoverTimer = setTimeout(() => {
				hoverTimer = null;
				triggerPrefetch();
			}, HOVER_DWELL_MS);
		}
	};

	const handlePointerLeave = (event: PointerEvent): void => {
		onPointerLeave$?.(event);
		clearHoverTimer();
	};

	const handleFocus = (event: FocusEvent): void => {
		onFocus$?.(event);
		if (prefetch === 'hover') {
			clearHoverTimer();
			triggerPrefetch();
		}
	};

	const handleTouchStart = (event: TouchEvent): void => {
		onTouchStart$?.(event);
		if (prefetch === 'hover') {
			clearHoverTimer();
			triggerPrefetch();
		}
	};

	return (
		<a
			{...anchorProps}
			ref={anchorRef}
			href={resolvedHref}
			class={combinedClass}
			aria-current={ariaCurrent}
			onClick$={handleClick}
			onPointerEnter$={handlePointerEnter}
			onPointerLeave$={handlePointerLeave}
			onFocus$={handleFocus}
			onTouchStart$={handleTouchStart}>
			{children}
		</a>
	);
}
