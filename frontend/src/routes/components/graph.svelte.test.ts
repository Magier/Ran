import { render } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { expect, it, vi } from 'vitest';
import type cytoscape from 'cytoscape';
import Graph from './graph.svelte';

// Keep the real graph effects and Cytoscape events. jsdom has no canvas or layout,
// so start from a deterministic preset and skip plugin registration.
let cy: cytoscape.Core;
vi.mock('cytoscape', async (importOriginal) => {
	const { default: create } = await importOriginal<{ default: typeof cytoscape }>();
	return {
		default: Object.assign(
			(options: cytoscape.CytoscapeOptions) => {
				cy = create({ ...options, container: undefined, headless: true, styleEnabled: true });
				cy.expandCollapse = vi.fn();
				return cy;
			},
			{ use: vi.fn() }
		)
	};
});
vi.mock('./elk_layout', async (importOriginal) => ({
	...(await importOriginal<typeof import('./elk_layout')>()),
	createElkLayout: () => ({ name: 'preset', positions: { pod: { x: 140, y: 70 } }, fit: false })
}));
vi.mock('#lib/components/CampaignState.svelte.js', () => ({ getCampaignState: () => campaign }));

function snapshot(id: string, parent?: string) {
	const node = (id: string, kind: string, parent?: string) => ({
		id,
		name: id,
		kind,
		parent,
		entity: {},
		compromised: kind === 'Pod'
	});
	const nodes = [node(id, 'Pod', parent)];
	if (id !== 'pod') nodes.push(node('svc', 'Service'));
	if (parent) nodes.push(node(parent, 'Namespace'), node('account', 'ServiceAccount', parent));
	return {
		nodes,
		edges: id === 'pod' ? [] : [{ id: 'ref', sourceId: id, targetId: 'svc', name: 'references' }]
	};
}
const campaign = $state({
	campaignId: 0,
	uiConfig: { namespaces: { included: [], excluded: [] } },
	entityAliases: {} as Record<string, string>,
	graph: snapshot('pod')
});

it('keeps the selected pod in place through discovery and namespace reassignment', () => {
	using _bounds = vi
		.spyOn(HTMLElement.prototype, 'getBoundingClientRect')
		.mockReturnValue(new DOMRect(0, 0, 1100, 640));
	render(Graph, {
		props: { selectedObjectId: '' },
		context: new Map([['theme', { isDark: false }]])
	});
	flushSync();
	cy.$id('pod').select();
	flushSync();
	const start = { ...cy.$id('pod').position() };
	expect(start).toEqual({ x: 140, y: 70 });
	for (const [from, to, parent] of [
		['pod', 'provisional', undefined],
		['provisional', 'resolved', 'demo']
	] as const) {
		campaign.entityAliases[from] = to;
		campaign.graph = snapshot(to, parent);
		flushSync();
		expect(cy.$id('svc').nonempty()).toBe(true);
		expect(cy.$id(to).position()).toEqual(start);
		expect(cy.nodes(':selected').map((n) => n.id())).toEqual([to]);
	}
	expect(cy.$id('resolved').parent().first().id()).toBe('demo');
	// A new child starts at the known pod while storage already holds the
	// final coordinates. Interrupting the animation must restore that target.
	const destination = JSON.parse(sessionStorage.getItem('nodePositions')!).account;
	expect(destination).not.toEqual(start);
	expect(cy.$id('account').position()).toEqual(start);
	cy.$id('resolved').emit('grab');
	expect(cy.$id('account').position()).toEqual(destination);
});
