import type cytoscape from 'cytoscape';
import type { PosMap } from './graph_nodes';

/**
 * Record the node the user explicitly dragged. Call this from `dragfreeon`,
 * which fires only for the grabbed node rather than every carried descendant.
 */
export function captureManualPosition(node: cytoscape.NodeSingular, manualPositions: PosMap): void {
	const { x, y } = node.position();
	// Cytoscape reuses and mutates its position object during layouts. Store a
	// value snapshot so ELK cannot mutate the manual coordinate through a shared
	// reference before it is restored.
	manualPositions[node.id()] = { x, y };
}

/**
 * Expand manually positioned compounds into leaf constraints for ELK.
 * Cytoscape lays out only leaf nodes, so fixing their current coordinates keeps
 * the compound stable during the layout calculation. The compound itself is
 * restored afterward to account for any newly discovered children.
 */
export function fixedPositionsForLayout(cy: cytoscape.Core, manualPositions: PosMap): PosMap {
	const fixedPositions = { ...manualPositions };
	Object.keys(manualPositions).forEach((id) => {
		const node = cy.getElementById(id);
		if (node.empty() || !node.isParent()) return;
		node.descendants().forEach((descendant) => {
			if (!descendant.isParent()) {
				const { x, y } = descendant.position();
				fixedPositions[descendant.id()] = { x, y };
			}
		});
	});
	return fixedPositions;
}

/** Reapply hard user choices after an automatic layout has positioned the graph. */
export function restoreManualPositions(cy: cytoscape.Core, manualPositions: PosMap): void {
	const nodesToRestore = Object.entries(manualPositions)
		.map(([id, position]) => ({ node: cy.getElementById(id), position }))
		.filter(({ node }) => node.nonempty())
		// Restore children first and compounds last, so an explicitly moved
		// compound remains the final anchor even when it gained new children.
		.sort(({ node: a }, { node: b }) => b.ancestors().length - a.ancestors().length);

	cy.batch(() => {
		nodesToRestore.forEach(({ node, position }) => node.position(position));
	});
}

/** Plan coordinate transfers for the API's flattened aliases. Existing
 * destinations keep their location. In a merge, pins take priority over the
 * caller's preferred source, then the first available location wins. */
export function inheritAliasPositions(
	cy: cytoscape.Core,
	aliases: Readonly<Record<string, string>>,
	previous: ReadonlySet<string>,
	current: ReadonlySet<string>,
	positions: Readonly<PosMap>,
	manual: Readonly<PosMap>,
	preferredSource?: string
) {
	const stable = new Set(previous);
	const aliasesBySource = new Map<string, string>();
	const renamed = new Map<string, string>();
	const inherited: PosMap = {};
	const pins: PosMap = {};
	for (const [from, to] of Object.entries(aliases)) {
		if (!previous.has(from) || current.has(from) || !current.has(to)) continue;
		aliasesBySource.set(from, to);
		if (previous.has(to)) continue;
		const node = cy.$id(from);
		const point = node.nonempty() ? node.position() : (manual[from] ?? positions[from]);
		if (!point) continue;
		if (stable.has(to) && (pins[to] || (!manual[from] && from !== preferredSource))) continue;
		inherited[to] = { ...point };
		if (manual[from]) pins[to] = { ...manual[from] };
		stable.add(to);
		renamed.set(to, from);
	}
	return { stable, aliasesBySource, renamed, inherited, pins };
}
