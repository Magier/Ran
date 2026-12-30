import { COLLAPSED_NODE_CLASS } from './graph_compounds';
import { inheritAliasPositions } from './graph_positions';
import { placeNewNodes } from './graph_growth';
import { DEFAULT_LAYOUT_PARAMS } from './elk_layout';
import { overlaps } from './incremental_layout';
import { describe, expect, it } from 'vitest';
import cytoscape from 'cytoscape';
import type { Graph, Node } from '#lib/api/index.js';
import { reconcileGraph } from './graph_reconciliation';
import { restoreConsolidatedEdges } from './graph_edges';

function node(id: string, kind: string, parent?: string): Node {
	return { id, name: id, entityId: id, kind, parent, entity: { name: id }, provenance: ['action'] };
}
function fixture() {
	const cy = cytoscape({ headless: true, styleEnabled: true, layout: { name: 'preset' } });
	const graph: Graph = {
		rootNodeId: 'd',
		nodes: [node('d', 'Deployment'), node('a', 'Pod', 'd'), node('outside', 'UnknownSystem')],
		edges: [{ id: 'e', name: 'uses', sourceId: 'a', targetId: 'outside' }]
	};
	const positions = { a: { x: 120, y: 140 }, d: { x: 120, y: 140 }, outside: { x: 500, y: 240 } };
	const refresh = () => reconcileGraph(cy, structuredClone(graph), positions);
	refresh();
	const events: string[] = [];
	cy.on('data add remove move position', (e) => events.push(e.type + ' ' + e.target.id()));
	return { cy, graph, refresh, events };
}
describe('live graph reconciliation', () => {
	it('distinguishes new relations from edges following a changed endpoint', () => {
		const { cy, graph, refresh } = fixture();
		graph.edges[0].sourceId = 'd';
		graph.edges.push({ id: 'fresh', sourceId: 'a', targetId: 'd', name: 'uses' });
		expect(refresh().newEdges).toEqual(['fresh']);
		expect(refresh().newEdges).toEqual([]);
		cy.destroy();
	});
	it('issues no writes for identical data and updates only changed fields', () => {
		const { cy, graph, refresh, events } = fixture();
		cy.$id('outside').select();
		graph.nodes.reverse();
		refresh();
		expect(events).toEqual([]);
		graph.nodes[1].isRunning = true;
		graph.edges[0].broken = true;
		refresh();
		expect(events).toEqual(['data a', 'data e']);
		delete graph.nodes[1].isRunning;
		delete graph.edges[0].broken;
		refresh();
		expect(cy.$id('a').data('isRunning')).toBeUndefined();
		expect(cy.$id('e').data('broken')).toBe(false);
		expect(cy.$id('outside').selected()).toBe(true);
		cy.destroy();
	});
	it('keeps hidden children detached while projecting new and removed relations', () => {
		const { cy, graph, refresh, events } = fixture();
		const group = cy.$id('d');
		cy.$id('e').move({ source: 'd' });
		const detached = cy.$id('a').remove();
		group.addClass(COLLAPSED_NODE_CLASS).position({ x: 225, y: 220 });
		events.length = 0;
		graph.nodes[1].compromised = true;
		refresh();
		expect(events).toEqual(['data d']);
		expect(group.data('containsCompromised')).toBe(true);
		graph.nodes.push(node('b', 'Pod', 'd'));
		graph.edges.push(
			{ id: 'f', name: 'owns', sourceId: 'b', targetId: 'outside' },
			{ id: 'internal', name: 'owns', sourceId: 'a', targetId: 'b' }
		);
		expect(refresh().newEdges).toEqual(['f']);
		expect(cy.nodes().length).toBe(2);
		expect(cy.$id('internal').empty()).toBe(true);
		expect(cy.edges(':visible').map((e) => e.id())).toEqual(['meta-d-to-outside']);
		events.length = 0;
		expect(refresh().newEdges).toEqual([]);
		expect(events).toEqual([]);
		// A label change rebuilds the visible meta-edge without discovering a relation.
		graph.edges[1].name = 'references';
		expect(refresh().newEdges).toEqual([]);
		expect(cy.edges(':visible').map((e) => e.id())).toEqual(['meta-d-to-outside']);
		graph.edges.shift();
		refresh();
		expect(cy.edges(':visible').map((e) => e.id())).toEqual(['f']);
		expect(group.position()).toEqual({ x: 225, y: 220 });
		expect(events.some((e) => e.startsWith('position'))).toBe(false);
		group.removeClass(COLLAPSED_NODE_CLASS);
		detached.restore();
		restoreConsolidatedEdges(cy, group);
		refresh();
		expect(cy.$id('a').data('compromised')).toBe(true);
		expect(cy.$id('b').parent().first().id()).toBe('d');
		expect(cy.$id('f').source().id()).toBe('b');
		expect(cy.$id('internal').target().id()).toBe('b');
		cy.destroy();
	});
	it('preserves a surviving child and its position when its parent is replaced', () => {
		const { cy, graph, refresh } = fixture();
		const before = { ...cy.$id('a').position() };
		graph.nodes.shift();
		graph.nodes[0].parent = 'replacement';
		graph.nodes.push(node('replacement', 'Namespace'));
		refresh();
		expect(cy.$id('a').parent().first().id()).toBe('replacement');
		expect(cy.$id('a').position()).toEqual(before);
		expect(cy.$id('e').source().id()).toBe('a');
		cy.destroy();
	});
});

it('wraps a renamed pod and its services without moving the pod behind the default namespace', () => {
	const cy = cytoscape({ headless: true, styleEnabled: true, layout: { name: 'preset' } });
	cy.extent = () => ({ x1: 0, x2: 900, y1: 0, y2: 650, w: 900, h: 650 });
	const first: Graph = {
		rootNodeId: 'ran',
		nodes: [
			node('ran', 'C2'),
			node('provisional', 'Pod'),
			node('cluster', 'Cluster'),
			node('default', 'Namespace', 'cluster'),
			node('api', 'Service', 'default'),
			node('parked', 'Service', 'cluster')
		],
		edges: []
	};
	const positions = {
		ran: { x: 50, y: 300 },
		provisional: { x: 220, y: 300 },
		api: { x: 255, y: 300 },
		parked: { x: 400, y: 310 }
	};
	reconcileGraph(cy, first, positions);
	const next: Graph = {
		rootNodeId: 'ran',
		nodes: [
			first.nodes[0],
			...first.nodes.slice(2, 5),
			node('demo', 'Namespace', 'cluster'),
			node('resolved', 'Pod', 'demo'),
			node('service', 'Service', 'demo'),
			node('account', 'ServiceAccount', 'demo'),
			node('worker', 'Node', 'cluster')
		],
		edges: [{ id: 'runs', sourceId: 'resolved', targetId: 'worker', name: 'runs-on' }]
	};
	const { stable, aliasesBySource, inherited } = inheritAliasPositions(
		cy,
		{ provisional: 'resolved', parked: 'service' },
		new Set(first.nodes.map((n) => n.id)),
		new Set(next.nodes.map((n) => n.id)),
		positions,
		{},
		'provisional'
	);
	reconcileGraph(cy, next, { ...positions, ...inherited });
	placeNewNodes(cy.elements(), stable, DEFAULT_LAYOUT_PARAMS);
	expect(aliasesBySource.get('provisional')).toBe('resolved');
	expect(cy.$id('resolved').position()).toEqual(positions.provisional);
	expect(cy.$id('service').position()).toEqual(positions.parked);
	expect(cy.$id('ran').position()).toEqual(positions.ran);
	expect(cy.$id('default').position().x).toBeGreaterThanOrEqual(positions.provisional.x);
	expect(overlaps(cy.$id('demo').boundingBox(), cy.$id('default').boundingBox())).toBe(false);
	cy.destroy();
});

it('clears omitted projection keys without clearing plugin data on nodes or edges', () => {
	const { cy, graph, refresh, events } = fixture();
	// Simulate a future optional API field without teaching the patcher its name.
	Object.assign(graph.nodes[1], { futureNodeField: 'old' });
	Object.assign(graph.edges[0], { futureEdgeField: 42 });
	refresh();
	const n = cy.$id('a');
	expect(n.data('futureNodeField')).toBe('old');
	const e = cy.$id('e');
	expect(e.data('futureEdgeField')).toBe(42);
	n.data('collapsedChildren', cy.collection());
	e.data('originalEnds', { source: n, target: cy.$id('outside') });
	const children = n.data('collapsedChildren');
	const ends = e.data('originalEnds');
	Reflect.deleteProperty(graph.nodes[1], 'futureNodeField');
	Reflect.deleteProperty(graph.edges[0], 'futureEdgeField');
	refresh();
	expect(n.data('futureNodeField')).toBeUndefined();
	expect(e.data('futureEdgeField')).toBeUndefined();
	expect(n.data('collapsedChildren')).toBe(children);
	expect(e.data('originalEnds')).toBe(ends);
	events.length = 0;
	refresh();
	expect(events).toEqual([]);
	cy.destroy();
});
