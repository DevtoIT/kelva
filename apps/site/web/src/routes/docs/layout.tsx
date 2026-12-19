import type { Component } from '@kelva/core';

import { Slot } from '@kelva/router';

import { DocsPager } from '~/components/docs/DocsPager';
import { DocsSidebar } from '~/components/docs/DocsSidebar';
import { DocsToc } from '~/components/docs/DocsToc';
import { Sheet } from '~/components/Sheet';

import '../../prose.css';

export interface DocsLayoutProps {
	pathname: string;
}

export const DocsLayout: Component<DocsLayoutProps> = (props) => (
	<Sheet ariaLabel="Documentation" headerLeft="Kelva · Documentation" headerRight="Reference & Guides" flush>
		<div class="grid grid-cols-1 items-start lg:grid-cols-[230px_minmax(0,1fr)] xl:grid-cols-[230px_minmax(0,1fr)_210px]">
			<DocsSidebar />
			<div class="min-w-0 px-4.5 pt-6 pb-8 md:px-10 md:pt-7 md:pb-11">
				<article data-docs-article class="datasheet-prose">
					<Slot />
				</article>
				<DocsPager pathname={props.pathname} />
			</div>
			<DocsToc pathname={props.pathname} />
		</div>
	</Sheet>
);

export default DocsLayout;
