import type cytoscape from 'cytoscape';
import { spacingFor, type LayoutParams } from './elk_layout';
import { collisionMoves, growthGroups, placeSiblings } from './incremental_layout';

function applyMoves(cy: cytoscape.Core, moves: ReadonlyMap<string, cytoscape.Position>) {
	for (const [id, delta] of moves) cy.$id(id).shift(delta);
}

export function placeNewNodes(
	elements: cytoscape.CollectionReturnValue,
	previous: ReadonlySet<string>,
	params: LayoutParams,
	manual: Record<string, cytoscape.Position> = {}
) {
	const cy = elements.cy();
	const parents = new Map<string, string | undefined>();
	elements.nodes().forEach((n) => {
		parents.set(n.id(), n.isChild() ? n.parent().first().id() : undefined);
	});
	const edges = elements.edges().map((e) => ({ source: e.source().id(), target: e.target().id() }));
	const box = (id: string) => cy.$id(id).boundingBox();
	for (const group of growthGroups(parents, edges, previous)) {
		const { ids, existing, parent } = group;
		// Read live geometry after each translation. Cytoscape recomputes compound
		// bounds from the children, including label and padding dimensions.
		for (const { id, children } of group.wrappers) {
			const entry = children.reduce(
				(x, child) => Math.min(x, cy.$id(child).position().x),
				Infinity
			);
			resolveCollisions(
				existing.map((key) => cy.$id(key)),
				params,
				manual,
				cy.$id(id),
				entry
			);
		}
		if (existing.length === ids.length) continue;
		const fixed = new Set(existing);
		const items = ids.map((id) => ({ id, box: box(id), existing: fixed.has(id) }));
		applyMoves(
			cy,
			placeSiblings(
				items,
				group.links,
				spacingFor(params, !!parent),
				group.useViewport ? cy.extent() : undefined,
				group.obstacles.map(box)
			)
		);
	}
}

function resolveCollisions(
	group: cytoscape.NodeSingular[],
	params: LayoutParams,
	manual: Record<string, cytoscape.Position>,
	expanded?: cytoscape.NodeSingular,
	entryX?: number
) {
	const items = group.map((n) => ({
		id: n.id(),
		box: n.boundingBox(),
		pinned:
			!!manual[n.id()] ||
			n
				.descendants()
				.toArray()
				.some((child) => !!manual[child.id()])
	}));
	const gap = spacingFor(params, !expanded || expanded.isChild());
	if (group.length)
		applyMoves(
			group[0].cy(),
			collisionMoves(items, gap, expanded?.id(), entryX, expanded?.cy().extent())
		);
}

/** Resolve collisions locally after an expansion. Keep manually placed subtrees fixed. */
export function resolveExpansion(
	node: cytoscape.NodeSingular,
	params: LayoutParams,
	manual: Record<string, cytoscape.Position>
) {
	const cy = node.cy();

	resolveCollisions(node.children(':visible').toArray(), params, manual);
	for (const expanded of [node, ...node.ancestors().toArray()]) {
		resolveCollisions(
			(expanded.isChild()
				? expanded.parent().children(':visible')
				: cy.nodes(':visible:orphan')
			).toArray(),
			params,
			manual,
			expanded
		);
	}
}
