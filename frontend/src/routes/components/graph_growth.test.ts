import { describe, expect, it } from 'vitest';
import cytoscape from 'cytoscape';
import { overlaps } from './incremental_layout';
import { placeNewNodes, resolveExpansion } from './graph_growth';
import { DEFAULT_LAYOUT_PARAMS as defaults } from './elk_layout';

function graph() {
	const cy = cytoscape({
		headless: true,
		styleEnabled: true,
		layout: { name: 'preset' },
		elements: [
			{ data: { id: 'host' } },
			{ data: { id: 'source', parent: 'host' }, position: { x: 650, y: 210 } }
		]
	});
	cy.viewport({ zoom: 2, pan: { x: -1000, y: -200 } });
	return cy;
}
const original = new Set(['host', 'source']);

describe('incremental placement', () => {
	it.each([0, 24, 80])(
		'leaves exactly %i units between compound and new neighbor',
		(layerSpacing) => {
			const cy = graph();
			const before = { ...cy.$id('host').position() };
			const pan = { ...cy.pan() };
			cy.add([
				{ data: { id: 'target' } },
				{ data: { id: 'e', source: 'source', target: 'target' } }
			]);
			placeNewNodes(cy.elements(), original, { ...defaults, layerSpacing });
			expect(cy.$id('target').boundingBox().x1 - cy.$id('host').boundingBox().x2).toBeCloseTo(
				layerSpacing
			);
			expect(cy.$id('host').position()).toEqual(before);
			expect(cy.pan()).toEqual(pan);
			expect(cy.zoom()).toBe(2);
			cy.destroy();
		}
	);

	it('grows a reversed batch from its connected source, including nested groups', () => {
		const cy = graph();
		cy.add([
			{ data: { id: 'last' } },
			{ data: { id: 'other' } },
			{ data: { id: 'nested', parent: 'other' } },
			{ data: { id: 'pod', parent: 'nested' } },
			{ data: { id: 'e2', source: 'pod', target: 'last' } },
			{ data: { id: 'e1', source: 'source', target: 'pod' } }
		]);
		placeNewNodes(cy.elements(), original, defaults);
		const other = cy.$id('other').boundingBox();
		expect(other.x1 - cy.$id('host').boundingBox().x2).toBeCloseTo(defaults.layerSpacing);
		expect(cy.$id('last').boundingBox().x1 - other.x2).toBeCloseTo(defaults.layerSpacing);
		cy.destroy();
	});

	it('keeps the previous child in place when a sibling appears', () => {
		const cy = graph();
		cy.add({ data: { id: 'second', parent: 'host' } });
		placeNewNodes(cy.elements(), original, defaults);
		expect(cy.$id('source').position()).toEqual({ x: 650, y: 210 });
		expect(cy.$id('second').boundingBox().x1 - cy.$id('source').boundingBox().x2).toBeCloseTo(
			defaults.compoundLayerSpacing
		);
		cy.destroy();
	});

	it('packs disconnected nodes without overlap or subsequent drift', () => {
		const cy = graph();
		cy.add(Array.from({ length: 20 }, (_, i) => ({ data: { id: 'new' + i } })));
		placeNewNodes(cy.elements(), original, defaults);
		const before = cy.nodes().map((n) => ({ ...n.position() }));
		const boxes = cy.nodes(':orphan').map((n) => n.boundingBox());
		expect(boxes).toHaveLength(21);
		for (const [i, a] of boxes.entries())
			for (const b of boxes.slice(i + 1)) {
				expect(a.x2 <= b.x1 || a.x1 >= b.x2 || a.y2 <= b.y1 || a.y1 >= b.y2).toBe(true);
			}
		placeNewNodes(cy.elements(), new Set(cy.nodes().map((n) => n.id())), {
			...defaults,
			edgeNodeSpacing: 0
		});
		expect(cy.nodes().map((n) => n.position())).toEqual(before);
		cy.destroy();
	});
});

it('expands locally without shifting distant or manually pinned nodes', () => {
	const cy = graph();
	cy.add([
		{ data: { id: 'sibling', parent: 'host' }, position: { x: 650, y: 210 } },
		{ data: { id: 'blocked' }, position: { x: 657, y: 210 } },
		{ data: { id: 'pinned' }, position: { x: 650, y: 245 } },
		{ data: { id: 'distant' }, position: { x: 920, y: 520 } }
	]);
	resolveExpansion(cy.$id('host'), defaults, { pinned: { x: 650, y: 245 } });
	expect(cy.$id('distant').position()).toEqual({ x: 920, y: 520 });
	expect(cy.$id('pinned').position()).toEqual({ x: 650, y: 245 });
	expect(overlaps(cy.$id('blocked').boundingBox(), cy.$id('host').boundingBox())).toBe(false);
	expect(cy.$id('sibling').position()).not.toEqual(cy.$id('source').position());
	cy.destroy();
});

it('grows away from an external obstacle', () => {
	const cy = graph();
	cy.add([
		{ data: { id: 'neighbor' }, position: { x: 710, y: 210 } },
		{ data: { id: 'sibling', parent: 'host' } }
	]);
	placeNewNodes(cy.elements(), new Set([...original, 'neighbor']), defaults);
	expect(cy.$id('host').boundingBox().x2).toBeLessThan(cy.$id('neighbor').boundingBox().x1);
	expect(cy.$id('neighbor').position()).toEqual({ x: 710, y: 210 });
	cy.destroy();
});

it('uses free vertical space at the viewport edge without panning', () => {
	const cy = graph();
	const view = { x1: 600, x2: 700, y1: 150, y2: 370, w: 100, h: 220 };
	cy.extent = () => view;
	cy.add({ data: { id: 'new' } });
	const pan = { ...cy.pan() };
	placeNewNodes(cy.elements(), original, defaults);
	const target = cy.$id('new').boundingBox();
	expect(target.y1 - cy.$id('host').boundingBox().y2).toBeCloseTo(defaults.nodeSpacing);
	expect(target.y2).toBeLessThan(view.y2);
	expect(cy.pan()).toEqual(pan);
	cy.destroy();
});

it('slides a slightly overlapping neighbor on its original axis', () => {
	const cy = graph();
	const host = cy.$id('host').boundingBox();
	const below = cy.add({ data: { id: 'below' }, position: { x: 658, y: host.y2 + 15 } });
	const before = below.boundingBox().y1;
	expect(before).toBeLessThan(host.y2);
	resolveExpansion(cy.$id('host'), defaults, {});
	expect(below.position().x).toBe(658);
	expect(below.boundingBox().y1).toBeCloseTo(host.y2 + defaults.nodeSpacing);
	cy.destroy();
});

it('stacks discoveries to the right of the pod, including a namespace and an unlinked service', () => {
	const cy = graph();
	cy.extent = () => ({ x1: 0, x2: 1400, y1: 0, y2: 800, w: 1400, h: 800 });
	cy.add([{ data: { id: 'pod' } }, { data: { id: 'session', source: 'source', target: 'pod' } }]);
	placeNewNodes(cy.elements(), original, defaults);
	const known = new Set([...original, 'pod']);
	const before = cy.nodes().map((n) => ({ ...n.position() }));
	cy.add([
		{ data: { id: 'default' } },
		{ data: { id: 'kubernetes', parent: 'default' } },
		{ data: { id: 'first' } },
		{ data: { id: 'second' } },
		{ data: { id: 'unlinked' } },
		{ data: { id: 'one', source: 'pod', target: 'first' } },
		{ data: { id: 'two', source: 'pod', target: 'kubernetes' } },
		{ data: { id: 'three', source: 'second', target: 'pod' } }
	]);
	placeNewNodes(cy.elements(), known, defaults);
	const pod = cy.$id('pod').boundingBox();
	const boxes = ['first', 'second', 'default', 'unlinked'].map((id) => cy.$id(id).boundingBox());
	for (const [i, box] of boxes.entries()) {
		expect(box.x1).toBeCloseTo(pod.x2 + defaults.layerSpacing);
		for (const other of boxes.slice(i + 1)) expect(overlaps(box, other)).toBe(false);
	}
	expect([...known].map((id) => cy.$id(id).position())).toEqual(before);
	cy.destroy();
});

it('wraps on the source side when only the left column is empty', () => {
	const cy = graph();
	cy.extent = () => ({ x1: 0, x2: 680, y1: 0, y2: 500, w: 680, h: 500 });
	const anchor = cy.$id('host');
	const x = anchor.position().x;
	for (const id of ['one', 'two', 'three']) {
		cy.add([{ data: { id } }, { data: { id: 'edge-' + id, source: 'source', target: id } }]);
	}
	placeNewNodes(cy.elements(), original, defaults);
	const boxes = ['one', 'two', 'three'].map((id) => cy.$id(id).boundingBox());
	for (const [i, box] of boxes.entries()) {
		expect((box.x1 + box.x2) / 2).toBeGreaterThanOrEqual(x);
		expect(box.x2).toBeLessThanOrEqual(680);
		expect(overlaps(box, anchor.boundingBox())).toBe(false);
		for (const other of boxes.slice(i + 1)) expect(overlaps(box, other)).toBe(false);
	}
	cy.destroy();
});
