import type { Component, KelvaNode, MaybeSignal, Signal } from '@kelva/core';

import { computed, effectClient, isSignal, onMountClient, ref } from '@kelva/core';
import { isConstrainedNetwork } from '@kelva/core/internal';

import type { LinkProps, RouteComponentProps, RouteMatch, RouterInstance, RouterProps, SlotProps } from './types';

import { findRouterContext, findSlotContext, RouterContext, SlotContext } from './context';
import { applyDocumentHead, cleanupDocumentHead } from './head';
import { buildPath, formatSearch, parseLocation } from './matcher';
import { createRouter, getRouterSlotToken, observeRouterVisibleLink, performFullDocumentFallback } from './router';
import { isLinkActive, isModifiedClick, normalizePathname } from './url';

const HOVER_DWELL_MS = 65;

interface RouteSlotProps {
	readonly router: RouterInstance;
	readonly depth: number;
	readonly fallback?: KelvaNode | (() => KelvaNode);
}

const RouteSlot: Component<RouteSlotProps> = (props) => {
	const routerCtx = findRouterContext();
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

	return <SlotContext.Provider value={{ router: props.router, depth: props.depth }}>{slotNode}</SlotContext.Provider>;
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

	return (
		<RouterContext.Provider value={{ router, fallback: props.fallback, notFound: props.notFound }}>
			<RouteSlot router={router} depth={0} fallback={props.fallback} />
		</RouterContext.Provider>
	);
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

function isReactiveValue(value: unknown): boolean {
	return isSignal(value) || typeof value === 'function';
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

interface ResolvedLinkTarget {
	readonly targetPath: string;
	readonly external: boolean;
	readonly resolvedHref: string;
	readonly normalizedPathname: string | null;
}

function buildTargetPath<Path extends string>(props: LinkProps<Path>): string {
	const rawTo = props.to !== undefined ? unwrapMaybeSignal(props.to) : undefined;
	const rawHref = props.href !== undefined ? unwrapMaybeSignal(props.href) : undefined;
	const raw = (rawTo as string | undefined) ?? rawHref ?? '/';
	if (isExternalUrl(raw)) {
		return raw;
	}
	const rawParams = props.params !== undefined ? unwrapMaybeSignal(props.params) : undefined;
	const rawSearch = props.search !== undefined ? unwrapMaybeSignal(props.search) : undefined;
	const rawHash = props.hash !== undefined ? unwrapMaybeSignal(props.hash) : undefined;
	const built = rawParams !== undefined ? buildPath(raw, rawParams as Record<string, string | number>, rawSearch) : `${raw}${formatSearch(rawSearch)}`;
	if (rawHash === undefined || rawHash === '') {
		return built;
	}
	const hash = rawHash.startsWith('#') ? rawHash : `#${rawHash}`;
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
	const hasReactiveTarget =
		isReactiveValue(props.to) || isReactiveValue(props.href) || isReactiveValue(props.params) || isReactiveValue(props.search) || isReactiveValue(props.hash);

	const computeTargetInfo = (): ResolvedLinkTarget => {
		const targetPath = buildTargetPath(props);
		const external = isExternalUrl(targetPath);
		const resolvedHref = external || router === null ? targetPath : router.resolveHref(targetPath);
		const normalizedPathname = router !== null && !external ? normalizePathname(parseLocation(targetPath, router.location.peek().pathname, router.base).pathname) : null;
		return { targetPath, external, resolvedHref, normalizedPathname };
	};

	const targetSignal = hasReactiveTarget ? computed<ResolvedLinkTarget>(computeTargetInfo) : null;
	const staticTarget = targetSignal === null ? computeTargetInfo() : null;
	const getTargetInfo = (): ResolvedLinkTarget => (targetSignal !== null ? targetSignal.value : (staticTarget as ResolvedLinkTarget));
	const hrefAttr = targetSignal !== null ? computed<string>(() => targetSignal.value.resolvedHref) : (staticTarget as ResolvedLinkTarget).resolvedHref;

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
		const info = getTargetInfo();
		if (router !== null && !info.external && !isConstrainedNetwork()) {
			void router.prefetch(info.targetPath);
		}
	};

	const canPrefetchOnClient = router !== null && (hasReactiveTarget || !(staticTarget as ResolvedLinkTarget).external);

	if (prefetch === 'hover' && canPrefetchOnClient) {
		onMountClient(() => clearHoverTimer);
	}

	if (prefetch === 'visible' && canPrefetchOnClient) {
		onMountClient(() => {
			const el = anchorRef.value;
			if (el === null) {
				return;
			}
			return observeRouterVisibleLink(router, el, triggerPrefetch);
		});
	}

	const activeSignal =
		router !== null && (hasReactiveTarget || (staticTarget as ResolvedLinkTarget).normalizedPathname !== null)
			? computed<boolean>(() => {
					const info = getTargetInfo();
					if (info.normalizedPathname === null) {
						return false;
					}
					const isExact = exact !== undefined ? unwrapMaybeSignal(exact) === true : false;
					return isLinkActive(router.location.value.pathname, info.normalizedPathname, isExact);
				})
			: null;

	const baseClass = classProp ?? classNameProp;
	const hasActiveClass = activeClass !== undefined && (isReactiveValue(activeClass) || activeClass !== '');
	const combinedClass =
		hasActiveClass && activeSignal !== null
			? computed<string | undefined>(() => {
					const base = baseClass === undefined ? undefined : unwrapMaybeSignal(baseClass);
					const baseStr = typeof base === 'string' && base.length > 0 ? base : '';
					const resolvedActive = unwrapMaybeSignal(activeClass);
					const activeStr = typeof resolvedActive === 'string' ? resolvedActive.trim() : '';
					if (!activeSignal.value || activeStr === '') {
						return baseStr === '' ? undefined : baseStr;
					}
					return baseStr === '' ? activeStr : `${baseStr} ${activeStr}`;
				})
			: baseClass;

	const ariaCurrent = anchorProps['aria-current'] ?? (activeSignal !== null ? computed<string | undefined>(() => (activeSignal.value ? 'page' : undefined)) : undefined);

	const handleClick = (event: MouseEvent): void => {
		onClick$?.(event);
		const info = getTargetInfo();
		if (event.defaultPrevented || isModifiedClick(event) || info.external || router === null) {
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
		void router.navigate(info.targetPath, { replace, state }).catch(() => {
			performFullDocumentFallback(info.resolvedHref, replace === true);
		});
	};

	const handlePointerEnter = (event: PointerEvent): void => {
		onPointerEnter$?.(event);
		const info = getTargetInfo();
		if (prefetch === 'hover' && !info.external && router !== null && !isConstrainedNetwork()) {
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
			href={hrefAttr}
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
