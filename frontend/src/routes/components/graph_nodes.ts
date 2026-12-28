import type cytoscape from 'cytoscape';
import type { Node } from '#lib/api/index.js';
import { hasKnowledgeProvenance } from '#lib/knowledgeProvenance.js';

export type Pos = { x: number; y: number };
export type PosMap = Record<string, Pos>;

/** A graph node as cytoscape holds it: the API node plus the flags our styles key off. */
export type CyNode = {
	id: string;
	label: string;
	data: Node & { label: string; scenarioProvided: boolean };
	position?: Pos;
};

/** Forward all API fields. Reconciliation clears omitted data keys and
 * syncNodeParent handles structural changes separately. */
export function toCyNode(n: Node, nodePos: PosMap): CyNode {
	const label = n.displayName ?? n.name;
	const cyNode: CyNode = {
		id: n.id,
		label,
		data: { ...n, label, scenarioProvided: hasKnowledgeProvenance(n.provenance, 'scenario') }
	};

	if (Object.hasOwn(nodePos, n.id)) {
		cyNode.position = nodePos[n.id];
	} else if (n.name === 'Ran' || n.id === 'c2/Ran') {
		// Seed the operator node at a fixed spot so the first layout has an anchor.
		cyNode.position = { x: -100, y: 0 };
		nodePos[n.id] = cyNode.position;
	}

	return cyNode;
}

/**
 * Reconcile the compound membership of a node already in the graph.
 *
 * Cytoscape treats a node's parent as structure rather than data: it silently
 * drops a `parent` key passed to `data()`, leaving both the membership and the
 * value in `data` untouched. So the refresh in `graph.svelte`, which updates
 * existing nodes with `data(n.data)`, can never reparent anything - a node that
 * moved between compounds keeps rendering under the old one, and a node that
 * lost its parent stays inside a compound it no longer belongs to.
 *
 * `move()` is the only way to reparent, and it takes `null` to detach. It
 * rebuilds the element, so call it only when the parent actually changed;
 * classes, position and connected edges survive.
 *
 * Returns true when the node was moved.
 */
export function syncNodeParent(cy: cytoscape.Core, node: CyNode): boolean {
	const el = cy.getElementById(node.data.id);
	if (el.length === 0) return false;

	const current = el.isChild() ? el.parent().first().id() : null;
	const next = node.data.parent ?? null;
	if (current === next) return false;

	// Moving into a parent cytoscape does not hold yet would dangle the node.
	// Leave it put; the next refresh retries once the parent has been added.
	if (next !== null && cy.getElementById(next).length === 0) {
		return false;
	}

	el.move({ parent: next });
	return true;
}

/**
 * Detach backend-surviving descendants before obsolete compound nodes are
 * removed. Cytoscape removes a compound's entire subtree with the parent, even
 * when those descendants still exist in the next backend graph snapshot.
 * Their authoritative parents are restored with syncNodeParent after all new
 * compound nodes have been added.
 */
export function preserveSurvivingDescendants(
	cy: cytoscape.Core,
	currentNodeIds: ReadonlySet<string>
): string[] {
	const preserved = new Set<string>();
	cy.nodes()
		.filter((node) => !currentNodeIds.has(node.id()))
		.forEach((obsolete) => {
			obsolete.descendants().forEach((descendant) => {
				if (currentNodeIds.has(descendant.id())) preserved.add(descendant.id());
			});
		});

	preserved.forEach((id) => {
		const node = cy.getElementById(id);
		if (node.nonempty()) node.move({ parent: null });
	});
	return [...preserved];
}
