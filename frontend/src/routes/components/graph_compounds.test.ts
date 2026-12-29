import { describe, expect, it } from 'vitest';
import cytoscape from 'cytoscape';
import type { Node } from '#lib/api/index.js';
import { ancestorChain, prepareCompounds, COLLAPSED_NODE_CLASS } from './graph_compounds';

it('stops at a repeated parent without treating a node as its own ancestor', () => {
	const parents = new Map([
		['a', 'b'],
		['b', 'c'],
		['c', 'a']
	]);
	expect(ancestorChain('a', (id) => parents.get(id))).toEqual(['b', 'c']);
});

describe('compound updates', () => {
	it.each([true, false])(
		'releases the old group and reveals a new path only when compromised (%s)',
		(compromised) => {
			const cy = cytoscape({
				headless: true,
				elements: ['old', 'cluster', 'other'].map((id) => ({
					data: { id },
					classes: COLLAPSED_NODE_CLASS
				}))
			});
			const expanded: string[] = [];
			const node = (id: string, parent?: string): Node => ({
				id,
				name: id,
				entityId: id,
				kind: 'Namespace',
				parent
			});
			const nodes = [
				node('old'),
				node('remaining', 'old'),
				node('cluster'),
				node('ns', 'cluster'),
				{ ...node('resolved', 'ns'), kind: 'Pod', compromised },
				node('other'),
				{ ...node('stable', 'other'), compromised: true }
			];
			const result = prepareCompounds(
				cy,
				{
					expand: (n) => {
						expanded.push(n.first().id());
					}
				},
				nodes,
				new Map([
					['provisional', 'old'],
					['stable', 'other']
				]),
				new Map([['resolved', 'provisional']])
			);
			expect(expanded).toEqual(compromised ? ['old', 'cluster'] : ['old']);
			expect(result.collapse).toEqual(new Set(['old']));
			expect(result.reveal).toEqual(new Set(compromised ? ['ns', 'cluster'] : []));
			cy.destroy();
		}
	);
});
