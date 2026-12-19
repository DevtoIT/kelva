import type { Component, KelvaNode } from '@kelva/core';

export interface TableWrapProps {
	children?: KelvaNode;
}

export const TableWrap: Component<TableWrapProps> = (props) => <div class="doc-table-wrap my-5 overflow-x-auto">{props.children}</div>;

export default TableWrap;
