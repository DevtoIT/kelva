import type { AnchorHTMLAttributes, Component, KelvaNode, MaybeSignal, ReadonlySignal } from '@kelva/core';

type ExtractSegmentKey<Segment extends string> = Segment extends `:${infer Name}`
	? Name extends ''
		? never
		: Name
	: Segment extends `*${infer Name}`
		? Name extends ''
			? '*'
			: Name
		: Segment extends `[...${infer Name}]`
			? Name extends ''
				? never
				: Name
			: Segment extends `[${infer Name}]`
				? Name extends ''
					? never
					: Name
				: never;

type ExtractParamKeys<Path extends string> = Path extends `${infer Head}/${infer Tail}` ? ExtractSegmentKey<Head> | ExtractParamKeys<Tail> : ExtractSegmentKey<Path>;

export type PathParams<Path extends string> = string extends Path
	? Record<string, string>
	: [ExtractParamKeys<Path>] extends [never]
		? Record<string, never>
		: Record<ExtractParamKeys<Path>, string>;

export type PathParamValues<Path extends string> = string extends Path
	? Record<string, string | number>
	: [ExtractParamKeys<Path>] extends [never]
		? Record<string, never>
		: Record<ExtractParamKeys<Path>, string | number>;

export type SearchParamsInput = URLSearchParams | string | Record<string, string | number | boolean | null | undefined>;

export type SearchParamsUpdater = SearchParamsInput | ((prev: URLSearchParams) => SearchParamsInput | undefined) | ((prev: URLSearchParams) => void);

export interface RouterLocation {
	readonly pathname: string;
	readonly search: string;
	readonly hash: string;
	readonly href: string;
	readonly state?: unknown;
}

export interface DocumentMeta {
	readonly name?: string;
	readonly property?: string;
	readonly httpEquiv?: string;
	readonly content?: string;
	readonly key?: string;
	readonly [attr: string]: string | undefined;
}

export interface DocumentLink {
	readonly rel?: string;
	readonly href?: string;
	readonly key?: string;
	readonly [attr: string]: string | undefined;
}

export interface DocumentHeadValue {
	readonly title?: string;
	readonly description?: string;
	readonly canonical?: string;
	readonly meta?: readonly DocumentMeta[];
	readonly links?: readonly DocumentLink[];
}

export interface ResolvedDocumentHead {
	readonly title: string;
	readonly meta: readonly DocumentMeta[];
	readonly links: readonly DocumentLink[];
}

export interface DocumentHeadProps {
	readonly head: ResolvedDocumentHead;
	readonly params: Readonly<Record<string, string>>;
	readonly url: URL;
	readonly location: RouterLocation;
}

export type DocumentHead = DocumentHeadValue | ((props: DocumentHeadProps) => DocumentHeadValue);

export interface NavigateOptions {
	readonly replace?: boolean;
	readonly state?: unknown;
}

export interface RouteMatch<Params extends Record<string, string> = Record<string, string>> {
	readonly route: AnyRouteDefinition;
	readonly pattern: string;
	readonly pathname: string;
	readonly params: Params;
}

export interface RouteComponentProps<Params extends Record<string, string> = Record<string, string>> {
	readonly params: ReadonlySignal<Params>;
	readonly match: ReadonlySignal<RouteMatch<Params> | null>;
}

export interface RouteLoaderContext<Params extends Record<string, string> = Record<string, string>> {
	readonly params: Params;
	readonly searchParams: URLSearchParams;
	readonly signal: AbortSignal;
}

export type RouteLoader<Data = unknown, Params extends Record<string, string> = Record<string, string>> = (context: RouteLoaderContext<Params>) => Promise<Data> | Data;

export type RouteCacheScope = 'public' | 'private' | 'no-store';

export interface RouteCacheOptions {
	readonly maxAge?: number;
	readonly sMaxAge?: number;
	readonly staleWhileRevalidate?: number;
	readonly clientTtl?: number;
	readonly scope?: RouteCacheScope;
}

export type RouteComponent<Params extends Record<string, string> = Record<string, string>> = Component<Record<string, never>> | Component<RouteComponentProps<Params>>;

export type LazyRouteModule<Params extends Record<string, string> = Record<string, string>> =
	| RouteComponent<Params>
	| {
			readonly default: RouteComponent<Params>;
			readonly head?: DocumentHead;
			readonly loader?: RouteLoader<unknown, Params>;
			readonly staleTime?: number;
			readonly cache?: RouteCacheOptions;
	  };

export type LazyRouteLoader<Params extends Record<string, string> = Record<string, string>> = () => Promise<LazyRouteModule<Params>>;

export interface AnyRouteDefinition {
	readonly path: string;
	readonly id?: string;
	readonly component?: (props: never) => KelvaNode;
	readonly load?: () => Promise<
		| ((props: never) => KelvaNode)
		| {
				readonly default: (props: never) => KelvaNode;
				readonly head?: DocumentHead;
				readonly loader?: RouteLoader<unknown, Record<string, string>>;
				readonly staleTime?: number;
				readonly cache?: RouteCacheOptions;
		  }
	>;
	readonly loader?: RouteLoader<unknown, Record<string, string>>;
	readonly staleTime?: number;
	readonly cache?: RouteCacheOptions;
	readonly head?: DocumentHead;
	readonly chunks?: readonly string[];
	readonly meta?: Readonly<Record<string, unknown>>;
	readonly layouts?: readonly AnyRouteDefinition[];
	readonly notFound?: boolean;
	readonly children?: readonly AnyRouteDefinition[];
}

export interface RouteDefinition<
	Path extends string = string,
	Params extends Record<string, string> = PathParams<Path>,
	Children extends readonly AnyRouteDefinition[] = readonly AnyRouteDefinition[],
	Data = unknown,
> {
	readonly path: Path;
	readonly id?: string;
	readonly component?: RouteComponent<Params>;
	readonly load?: LazyRouteLoader<Params>;
	readonly loader?: RouteLoader<Data, Params>;
	readonly staleTime?: number;
	readonly cache?: RouteCacheOptions;
	readonly head?: DocumentHead;
	readonly chunks?: readonly string[];
	readonly meta?: Readonly<Record<string, unknown>>;
	readonly layouts?: readonly AnyRouteDefinition[];
	readonly notFound?: boolean;
	readonly children?: Children;
}

export type PrefetchStrategy = 'hover' | 'visible' | 'none';

export type SpeculationRulesMode = boolean | 'prefetch' | 'prerender';

export type RouterTransportFallbackReason = 'build_hash_mismatch' | 'layout_mismatch' | 'http_error' | 'unsupported' | 'network_error';

export interface RouterTransportContext {
	readonly to: RouterLocation;
	readonly from: RouterLocation;
	readonly replace: boolean;
	readonly state: unknown;
	readonly signal: AbortSignal;
}

export type RouterTransportResult =
	| { readonly kind: 'csr' }
	| { readonly kind: 'handled'; readonly finalUrl?: string }
	| { readonly kind: 'redirect'; readonly to: string; readonly replace?: boolean }
	| { readonly kind: 'fallback'; readonly reason: RouterTransportFallbackReason; readonly url?: string }
	| { readonly kind: 'abort' };

export interface RouterTransport {
	readonly name: string;
	navigate(context: RouterTransportContext): Promise<RouterTransportResult> | RouterTransportResult;
	prefetch?(location: RouterLocation): Promise<void> | void;
}

export interface RouterOptions {
	readonly routes: readonly AnyRouteDefinition[];
	readonly base?: string;
	readonly transport?: RouterTransport;
	readonly initialUrl?: string;
	readonly speculationRules?: SpeculationRulesMode;
	readonly viewTransition?: boolean;
}

export interface RouterInstance {
	readonly base: string;
	readonly routes: readonly AnyRouteDefinition[];
	readonly location: ReadonlySignal<RouterLocation>;
	readonly params: ReadonlySignal<Record<string, string>>;
	readonly searchParams: ReadonlySignal<URLSearchParams>;
	readonly matches: ReadonlySignal<readonly RouteMatch[]>;
	readonly head: ReadonlySignal<ResolvedDocumentHead>;
	readonly isNavigating: ReadonlySignal<boolean>;
	navigate(to: string, options?: NavigateOptions): Promise<void>;
	setSearchParams(next: SearchParamsUpdater, options?: NavigateOptions): Promise<void>;
	back(): void;
	forward(): void;
	prefetch(to: string): Promise<void>;
	resolveHref(to: string): string;
	isActive(to: string, exact?: boolean): boolean;
	attach(): () => void;
}

export interface RouterBaseProps {
	readonly fallback?: KelvaNode | (() => KelvaNode);
	readonly notFound?: KelvaNode | Component<Record<string, never>>;
}

export interface RouterWithInstanceProps extends RouterBaseProps {
	readonly router: RouterInstance;
	readonly routes?: never;
	readonly base?: never;
	readonly transport?: never;
	readonly initialUrl?: never;
	readonly speculationRules?: never;
	readonly viewTransition?: never;
}

export interface RouterWithRoutesProps extends RouterBaseProps, RouterOptions {
	readonly router?: never;
}

export type RouterProps = RouterWithInstanceProps | RouterWithRoutesProps;

export interface SlotProps {
	readonly fallback?: KelvaNode | (() => KelvaNode);
}

export interface LinkProps<Path extends string = string> extends Omit<AnchorHTMLAttributes<HTMLAnchorElement>, 'href'> {
	readonly to?: MaybeSignal<Path>;
	readonly href?: MaybeSignal<string>;
	readonly params?: MaybeSignal<PathParamValues<Path>>;
	readonly search?: MaybeSignal<SearchParamsInput | undefined>;
	readonly hash?: MaybeSignal<string | undefined>;
	readonly replace?: boolean;
	readonly state?: unknown;
	readonly activeClass?: MaybeSignal<string | undefined>;
	readonly exact?: MaybeSignal<boolean | undefined>;
	readonly prefetch?: PrefetchStrategy;
	readonly router?: RouterInstance;
}
